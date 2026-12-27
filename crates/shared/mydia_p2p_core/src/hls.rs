//! HLS streams: the client reading one, and the host answering one.

use iroh::endpoint::{Connection, RecvStream, SendStream, WriteError};
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot, watch};

use crate::{
    runtime, HlsRequest, HlsResponseHeader, MydiaRequest, MydiaResponse, PeerConnectionType,
};

/// Whole milliseconds in `d`. A `u64` of milliseconds spans hundreds of
/// millions of years, so saturating never changes a real measurement.
pub(crate) fn duration_ms(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Megabits per second for `bytes` moved in `elapsed_ms`, or 0 for a zero
/// interval. Used only in log lines.
#[expect(
    clippy::cast_precision_loss,
    reason = "log-only throughput figure; 52 bits of mantissa far exceed its precision"
)]
fn throughput_mbps(bytes: u64, elapsed_ms: u64) -> f64 {
    if elapsed_ms > 0 {
        (bytes as f64 * 8.0) / (elapsed_ms as f64 * 1000.0)
    } else {
        0.0
    }
}

/// Whole nanoseconds in `d`. A `u64` of nanoseconds spans about 584 years, far
/// beyond any timed transfer, so saturating never changes a real measurement.
#[cfg(feature = "host")]
fn duration_nanos(d: std::time::Duration) -> u64 {
    u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)
}

/// Streaming response for HLS requests on client side
pub struct HlsStreamResponse {
    /// Response header
    pub header: HlsResponseHeader,
    /// Receiver for data chunks. Dropping it ends the stream.
    ///
    /// `chunk_rx` closing only means there is no more data. Read `outcome`
    /// to learn whether the data was complete.
    pub chunk_rx: mpsc::Receiver<Vec<u8>>,
    /// How the stream ended, sent once the reading task stops: `Ok(())` when
    /// the server's zero-length terminator arrived (or the consumer dropped
    /// `chunk_rx`), `Err` when the stream was cut short by a read error,
    /// a reset, a lost connection or a cancel.
    pub outcome: oneshot::Receiver<Result<(), String>>,
    /// Ends the stream without dropping `chunk_rx`.
    pub cancel: HlsCancel,
}

/// Cancels a client-side HLS stream.
///
/// Cancelling stops the task reading the stream, tells the server to stop
/// sending, and ends `chunk_rx`. It is idempotent and never blocks. Dropping
/// every clone without calling `cancel` does not cancel anything; dropping
/// `chunk_rx` does.
#[derive(Clone, Debug)]
pub struct HlsCancel(Arc<watch::Sender<bool>>);

impl HlsCancel {
    /// A handle and the receiver the reading task watches. Public so a bridge
    /// crate can build an `HlsStreamResponse` of its own in tests.
    pub fn new() -> (Self, watch::Receiver<bool>) {
        let (tx, rx) = watch::channel(false);
        (Self(Arc::new(tx)), rx)
    }

    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
}

/// Prefix of the error [`HlsResponder`] returns when the client
/// stopped reading. Players do this on every seek, so callers can treat it
/// as the normal end of a transfer nobody wants any more.
pub const HLS_PEER_STOPPED: &str = "peer_stopped";

/// Formats a failed write, marking a client that stopped reading with
/// `HLS_PEER_STOPPED` so the caller can tell it from a real failure.
fn stream_write_error(context: &str, e: WriteError) -> String {
    match e {
        WriteError::Stopped(_) => format!("{HLS_PEER_STOPPED}: {context}"),
        other => format!("{context}: {other}"),
    }
}

/// Application error code a host resets an HLS stream with when it cannot
/// complete it. A stream that ends this way carries no zero-length
/// terminator, so a client's next read errors instead of seeing a short body
/// that looks complete.
const HLS_READER_FAILED: u32 = 1;

/// Answers one HLS stream request: the header, then chunks, then `finish`,
/// or a whole file range at once.
///
/// It owns the QUIC stream, so writes wait only on this peer's own reading.
/// Dropping it before the stream ended resets the stream, so a client never
/// takes a body cut short for a complete one. It holds nothing of the host:
/// once the host stops, every call fails.
#[derive(Debug)]
pub struct HlsResponder {
    send: SendStream,
    ended: bool,
}

impl HlsResponder {
    pub(crate) fn new(send: SendStream) -> Self {
        Self { send, ended: false }
    }

    /// Send the response header. Must come before any chunk.
    pub async fn send_header(&mut self, header: HlsResponseHeader) -> Result<(), String> {
        let data = serde_cbor::to_vec(&MydiaResponse::HlsHeader(header))
            .map_err(|e| format!("Failed to encode header: {e}"))?;
        self.write_frame(&data, "header").await
    }

    /// Send one chunk of the body. An empty one would read as the end of the
    /// stream, so it is skipped.
    pub async fn send_chunk(&mut self, data: &[u8]) -> Result<(), String> {
        if data.is_empty() {
            return Ok(());
        }
        self.write_frame(data, "chunk").await
    }

    /// End the stream after its last chunk.
    pub async fn finish(mut self) -> Result<(), String> {
        self.send
            .write_all(&[0u8; 4])
            .await
            .map_err(|e| stream_write_error("Failed to write terminator", e))?;
        self.send
            .finish()
            .map_err(|e| format!("Failed to finish stream: {e}"))?;
        self.ended = true;
        Ok(())
    }

    /// Give up on a stream that cannot be completed, such as after a storage
    /// read that failed part way. The same as dropping it, spelled out.
    pub fn abort(self) {
        drop(self);
    }

    /// A length-prefixed frame. The length is a u32; data that does not fit is
    /// refused rather than written with a truncated length.
    async fn write_frame(&mut self, data: &[u8], what: &str) -> Result<(), String> {
        let len = u32::try_from(data.len()).map_err(|_| {
            format!(
                "A {what} of {} bytes does not fit a u32 frame length",
                data.len()
            )
        })?;
        self.send
            .write_all(&len.to_be_bytes())
            .await
            .map_err(|e| stream_write_error(&format!("Failed to write {what} length"), e))?;
        self.send
            .write_all(data)
            .await
            .map_err(|e| stream_write_error(&format!("Failed to write {what}"), e))
    }

    /// Send `length` bytes of the file at `file_path` from `offset`, then end
    /// the stream. A blocking reader feeds the stream through a bounded
    /// channel, so memory stays at about 4 MB whatever the file size.
    ///
    /// Host role only: the reader needs `spawn_blocking` and `std::fs`,
    /// neither of which a browser has.
    #[cfg(feature = "host")]
    pub async fn stream_file_range(
        mut self,
        file_path: String,
        offset: u64,
        length: u64,
    ) -> Result<(), String> {
        const CHANNEL_CAPACITY: usize = 4; // 1 MB each

        let t0 = std::time::Instant::now();
        let (chunk_tx, mut chunk_rx) = mpsc::channel::<Vec<u8>>(CHANNEL_CAPACITY);

        // The closure owns `chunk_tx`, so its return drops it and signals end of data.
        let reader_path = file_path.clone();
        let reader = tokio::task::spawn_blocking(move || {
            read_file_chunks(&reader_path, offset, length, &chunk_tx)
        });

        let mut quic_write_nanos: u64 = 0;
        let mut total_bytes: u64 = 0;
        let mut write_chunks: u32 = 0;
        while let Some(chunk) = chunk_rx.recv().await {
            let started = std::time::Instant::now();
            self.send_chunk(&chunk).await?;
            quic_write_nanos += duration_nanos(started.elapsed());
            total_bytes += chunk.len() as u64;
            write_chunks += 1;
        }

        // `chunk_rx` closes both when the reader is done and when it failed, so
        // the reader's result is what says whether the stream is complete.
        // Returning early drops `self`, which resets the stream.
        let (io_ms, backpressure_ms, _reader_chunks) = reader
            .await
            .map_err(|e| format!("File reader task failed: {e}"))??;
        self.finish().await?;

        let total_ms = duration_ms(t0.elapsed());
        tracing::info!(
            "p2p_metrics_server: stream_complete bytes={} chunks={} total_ms={} io_ms={} backpressure_ms={} quic_write_ms={} throughput_mbps={:.2} path={}",
            total_bytes,
            write_chunks,
            total_ms,
            io_ms,
            backpressure_ms,
            quic_write_nanos / 1_000_000,
            throughput_mbps(total_bytes, total_ms),
            file_path
        );
        Ok(())
    }
}

impl Drop for HlsResponder {
    fn drop(&mut self) {
        if !self.ended {
            let _ = self.send.reset(HLS_READER_FAILED.into());
        }
    }
}

/// Blocking reader of [`HlsResponder::stream_file_range`]: sends the file range to
/// `chunk_tx` in 1 MB chunks. Returns the milliseconds spent reading, the
/// milliseconds spent waiting on a full channel, and the chunk count.
#[cfg(feature = "host")]
fn read_file_chunks(
    file_path: &str,
    offset: u64,
    length: u64,
    chunk_tx: &mpsc::Sender<Vec<u8>>,
) -> Result<(u64, u64, u32), String> {
    use std::io::{Read, Seek, SeekFrom};
    use std::time::Instant;

    const CHUNK_SIZE: usize = 1024 * 1024; // 1 MB

    let mut file = match std::fs::File::open(file_path) {
        Ok(f) => f,
        Err(e) => {
            tracing::error!("File open error: {}", e);
            return Err(format!("Failed to open {file_path}: {e}"));
        }
    };
    if let Err(e) = file.seek(SeekFrom::Start(offset)) {
        tracing::error!("Seek error: {}", e);
        return Err(format!("Failed to seek {file_path}: {e}"));
    }

    // Kept in u64: on a 32-bit target a range over 4 GiB would truncate
    // if narrowed to usize up front.
    let mut remaining = length;
    let mut io_nanos: u64 = 0;
    let mut backpressure_nanos: u64 = 0;
    let mut chunk_count: u32 = 0;

    while remaining > 0 {
        let to_read = usize::try_from(remaining).map_or(CHUNK_SIZE, |r| r.min(CHUNK_SIZE));
        let mut buf = vec![0u8; to_read];

        let io_start = Instant::now();
        match file.read_exact(&mut buf) {
            Ok(()) => {}
            Err(e) => {
                tracing::error!("Read error: {}", e);
                return Err(format!(
                    "Failed to read {file_path} after {chunk_count} chunks: {e}"
                ));
            }
        }
        io_nanos += duration_nanos(io_start.elapsed());

        remaining -= to_read as u64;
        chunk_count += 1;

        // Blocking send — back-pressures when channel is full
        let bp_start = Instant::now();
        if chunk_tx.blocking_send(buf).is_err() {
            // Receiver dropped (QUIC write failed or stream cancelled)
            tracing::debug!("stream_file_range: receiver dropped, stopping read");
            return Ok((
                io_nanos / 1_000_000,
                backpressure_nanos / 1_000_000,
                chunk_count,
            ));
        }
        backpressure_nanos += duration_nanos(bp_start.elapsed());
    }
    Ok((
        io_nanos / 1_000_000,
        backpressure_nanos / 1_000_000,
        chunk_count,
    ))
}

/// Reads the length-prefixed header that opens an HLS response.
async fn read_hls_header(recv: &mut RecvStream) -> Result<HlsResponseHeader, String> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| format!("Failed to read header length: {e}"))?;
    let header_len = u32::from_be_bytes(len_buf) as usize;

    if header_len == 0 {
        return Err("Empty header received".to_string());
    }

    let mut header_data = vec![0u8; header_len];
    recv.read_exact(&mut header_data)
        .await
        .map_err(|e| format!("Failed to read header: {e}"))?;

    let header_response: MydiaResponse = serde_cbor::from_slice(&header_data)
        .map_err(|e| format!("Failed to decode header: {e}"))?;

    match header_response {
        MydiaResponse::HlsHeader(h) => Ok(h),
        MydiaResponse::Error(e) => Err(format!("Server error: {e}")),
        _ => Err("Unexpected response type".to_string()),
    }
}

/// Send an HLS streaming request to a connected peer (client-side).
/// Returns a streaming response with header and channel for chunks.
pub(crate) async fn do_send_hls_request(
    conn: Connection,
    request: HlsRequest,
) -> Result<HlsStreamResponse, String> {
    use runtime::time::Instant;
    let t0 = Instant::now();

    let session_id = request.session_id.clone();
    let path = request.path.clone();

    let connection_type = PeerConnectionType::from_connection(&conn);

    // Open a bidirectional stream
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| format!("Failed to open stream: {e}"))?;
    let open_bi_ms = duration_ms(t0.elapsed());

    // Send the request
    let request = MydiaRequest::HlsStream(request);
    let request_data =
        serde_cbor::to_vec(&request).map_err(|e| format!("Failed to encode request: {e}"))?;

    send.write_all(&request_data)
        .await
        .map_err(|e| format!("Failed to send request: {e}"))?;

    send.finish()
        .map_err(|e| format!("Failed to finish send: {e}"))?;
    let request_sent_ms = duration_ms(t0.elapsed());

    let header = read_hls_header(&mut recv).await?;
    let header_received_ms = duration_ms(t0.elapsed());

    tracing::info!(
        "p2p_metrics: hls_request open_bi_ms={} request_sent_ms={} header_received_ms={} status={} content_length={} connection_type={} session={} path={}",
        open_bi_ms,
        request_sent_ms,
        header_received_ms,
        header.status,
        header.content_length,
        connection_type.as_str(),
        session_id,
        path
    );

    // Create a channel for streaming chunks
    let (chunk_tx, chunk_rx) = mpsc::channel::<Vec<u8>>(16);
    let (cancel, mut cancel_rx) = HlsCancel::new();
    let (outcome_tx, outcome) = oneshot::channel::<Result<(), String>>();
    let content_length = header.content_length;

    // Spawn a task to read chunks and send them through the channel
    runtime::spawn(async move {
        let mut total_bytes: u64 = 0;
        let mut chunk_count: u32 = 0;
        let transfer_start = Instant::now();

        // The reader waits in two places: on the server (a stall) and on
        // `chunk_tx` (nobody pulling). A cancel or a dropped receiver has to
        // end either wait. `Ok(_)` disables the cancel branch when every
        // `HlsCancel` is dropped, which is not a cancel.
        let (cancelled, result) = tokio::select! {
            result = forward_hls_chunks(&mut recv, &chunk_tx, &mut total_bytes, &mut chunk_count) => (false, result),
            Ok(_) = cancel_rx.wait_for(|cancelled| *cancelled) => (true, Err("cancelled".to_string())),
            // A dropped `chunk_rx` is the consumer's choice, as documented on
            // `HlsStreamResponse::outcome`, the same as `forward_hls_chunks`
            // returns when its send fails. Still stops the server.
            () = chunk_tx.closed() => (true, Ok(())),
        };

        if cancelled {
            // Dropping `recv` unread would also send STOP_SENDING; saying it
            // here keeps the server's stop from hinging on that.
            let _ = recv.stop(0u32.into());
        }

        let transfer_ms = duration_ms(transfer_start.elapsed());
        let total_ms = duration_ms(t0.elapsed());
        let throughput_mbps = throughput_mbps(total_bytes, transfer_ms);

        tracing::info!(
            "p2p_metrics: transfer_complete total_ms={} transfer_ms={} bytes={} content_length={} chunks={} throughput_mbps={:.2} cancelled={} connection_type={} session={} path={}",
            total_ms,
            transfer_ms,
            total_bytes,
            content_length,
            chunk_count,
            throughput_mbps,
            cancelled,
            connection_type.as_str(),
            session_id,
            path
        );

        if let Err(reason) = &result {
            tracing::warn!(
                "p2p_metrics: hls_stream_incomplete bytes={} content_length={} reason={} session={} path={}",
                total_bytes,
                content_length,
                reason,
                session_id,
                path
            );
        }

        // Closing `chunk_tx` is what ends the consumer's loop, so the outcome
        // is sent first and is readable by the time `chunk_rx` closes.
        let _ = outcome_tx.send(result);
        drop(chunk_tx);
    });

    Ok(HlsStreamResponse {
        header,
        chunk_rx,
        outcome,
        cancel,
    })
}

/// Reads length-prefixed chunks off `recv` and forwards them, until the zero
/// terminator, a read error, or a dropped receiver.
///
/// `Ok(())` for the terminator or a dropped receiver (the consumer's choice),
/// `Err` for a read failure before the terminator.
async fn forward_hls_chunks(
    recv: &mut RecvStream,
    chunk_tx: &mpsc::Sender<Vec<u8>>,
    total_bytes: &mut u64,
    chunk_count: &mut u32,
) -> Result<(), String> {
    loop {
        // Read chunk length
        let mut len_buf = [0u8; 4];
        if let Err(e) = recv.read_exact(&mut len_buf).await {
            tracing::debug!("HLS chunk length read failed: {}", e);
            return Err(format!("stream ended before the terminator: {e}"));
        }
        let chunk_len = u32::from_be_bytes(len_buf) as usize;

        // Zero length indicates end of stream
        if chunk_len == 0 {
            return Ok(());
        }

        // Read the chunk
        let mut chunk_data = vec![0u8; chunk_len];
        if let Err(e) = recv.read_exact(&mut chunk_data).await {
            tracing::error!("Failed to read chunk data: {}", e);
            return Err(format!("failed to read chunk data: {e}"));
        }

        *total_bytes += chunk_len as u64;
        *chunk_count += 1;

        // Send chunk through channel
        if chunk_tx.send(chunk_data).await.is_err() {
            tracing::debug!("HLS chunk receiver dropped");
            return Ok(());
        }
    }
}
