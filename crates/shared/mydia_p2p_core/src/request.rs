//! Sending one request to a peer and reading its answer.

use iroh::endpoint::Connection;

use crate::{runtime, MydiaRequest, MydiaResponse};

/// How long a remote-control request may go unanswered before the connection
/// it was sent on is given up for dead.
///
/// A phone that suspends the app leaves its connections open locally while
/// the other end has long since dropped them. Requests written to one of
/// those go nowhere, and they keep going nowhere until QUIC's own idle timer
/// fires, which a production log shows taking 52 seconds after resume. A
/// control request is answered by the target in milliseconds, so one that is
/// still unanswered after this long is far better evidence that the path is
/// gone than of a slow target.
///
/// Shrunk under `cfg(test)` to stay below the test `RESPONSE_TIMEOUT`, so the
/// regression test sees this fire rather than the responder's own timeout.
#[cfg(not(test))]
const CONTROL_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);
#[cfg(test)]
const CONTROL_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(100);

/// How long a GraphQL request may go unanswered before the connection it was
/// sent on is probed with a `Ping`.
///
/// A direct path can be selected and then go silent: production log
/// LOG-50PX02 shows every request on such a connection waiting about 35
/// seconds until iroh fell back to the relay, after which all of them
/// completed at once. A slow server is not that: its core answers `Ping`
/// itself, in the per-connection accept loop, which hands every other request
/// to a queue rather than waiting on the host app (see `serve::accept_streams`).
/// A server whose GraphQL pipeline is slow or backed up still answers the
/// probe promptly, so a probe tells a dead path from a slow query, and only
/// the dead path is given up on.
///
/// The probe is cheap and a live connection always answers it, so it runs
/// early. A dead path shows up hardest at startup: a client on the same LAN
/// as its server moves from the relay to a direct path within milliseconds of
/// connecting, while its first batch of requests is in flight, and a Wi-Fi
/// mesh backhaul that drops most of that flow's packets leaves every one of
/// them unanswered. iroh keeps sending on the selected path rather than
/// falling back to the relay, so this probe is what ends the stall. At 6s
/// plus a 3s probe it cost every such launch 9 seconds; now it costs about
/// 4.5. A probe that answers is repeated every interval while the request is
/// still pending, so a path that dies later is caught too.
///
/// Shrunk under `cfg(test)` to stay below the test `RESPONSE_TIMEOUT`.
#[cfg(not(test))]
const STALL_PROBE_AFTER: std::time::Duration = std::time::Duration::from_millis(1500);
#[cfg(test)]
const STALL_PROBE_AFTER: std::time::Duration = std::time::Duration::from_millis(50);

/// How long the `Ping` sent after [`STALL_PROBE_AFTER`] may take.
///
/// Kept generous: a probe that fails closes the whole connection, which
/// interrupts any media stream sharing it and can report failure for a
/// mutation that already committed. Relayed and cellular round trips can spike
/// well past their usual 20 to 150ms, so a live path gets the full 3s.
#[cfg(not(test))]
const STALL_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
#[cfg(test)]
const STALL_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(100);

#[derive(Debug, PartialEq)]
enum StallOutcome<T> {
    /// The request finished, successfully or not, on its own.
    Finished(T),
    /// The request was still pending and the probe failed or timed out.
    Stalled,
}

/// Await `request`. Each time it has been pending for another `probe_after`,
/// run `probe`, bounded by `probe_timeout`, while the request keeps running.
///
/// A probe that answers means the path is alive for now, so the request gets
/// no deadline, but it is probed again after the next `probe_after`: a path
/// can die after answering once. A probe that errors or times out means it is
/// dead.
async fn await_with_stall_probe<T, R, P, PF>(
    request: R,
    mut probe: P,
    probe_after: std::time::Duration,
    probe_timeout: std::time::Duration,
) -> StallOutcome<T>
where
    R: std::future::Future<Output = T>,
    P: FnMut() -> PF,
    PF: std::future::Future<Output = Result<(), String>>,
{
    futures::pin_mut!(request);
    loop {
        if let Ok(result) = runtime::time::timeout(probe_after, &mut request).await {
            return StallOutcome::Finished(result);
        }

        let probe = runtime::time::timeout(probe_timeout, probe());
        futures::pin_mut!(probe);
        match futures::future::select(&mut request, probe).await {
            futures::future::Either::Left((result, _)) => return StallOutcome::Finished(result),
            futures::future::Either::Right((Ok(Ok(())), _)) => {}
            futures::future::Either::Right(_) => return StallOutcome::Stalled,
        }
    }
}

/// Send a request, giving up on the connection itself if a remote-control
/// request goes unanswered for [`CONTROL_REQUEST_TIMEOUT`].
///
/// Closing is the point: `Peers::current` keeps handing out the newest
/// connection for as long as it is open, so a dead one that is merely
/// timed out here would swallow every later request too. Closed, it is pruned
/// like any other, and the caller's next request dials a fresh one on demand.
///
/// Remote control has the fixed timeout above. GraphQL can legitimately take
/// longer than any bound worth setting, so it is probed instead (see
/// [`STALL_PROBE_AFTER`]): only a connection that also fails a ping is given
/// up on. Media streams are unchanged and have their own recovery.
pub(crate) async fn send_request_on(
    conn: Connection,
    request: MydiaRequest,
) -> Result<MydiaResponse, String> {
    if matches!(request, MydiaRequest::GraphQL(_)) {
        let probe_conn = conn.clone();
        let outcome = await_with_stall_probe(
            do_send_request(conn.clone(), request),
            move || {
                let probe_conn = probe_conn.clone();
                async move {
                    match do_send_request(probe_conn, MydiaRequest::Ping).await? {
                        MydiaResponse::Pong => Ok(()),
                        other => Err(format!("unexpected probe response: {other:?}")),
                    }
                }
            },
            STALL_PROBE_AFTER,
            STALL_PROBE_TIMEOUT,
        )
        .await;
        return match outcome {
            StallOutcome::Finished(result) => result,
            StallOutcome::Stalled => {
                let waited = STALL_PROBE_AFTER + STALL_PROBE_TIMEOUT;
                tracing::warn!(
                    "GraphQL request to {} unanswered and a ping got no reply after {}ms; closing the connection",
                    conn.remote_id(),
                    waited.as_millis()
                );
                conn.close(0u32.into(), b"request stalled");
                Err(format!(
                    "connection_stalled: no answer to a ping after {}s",
                    waited.as_secs()
                ))
            }
        };
    }

    if !matches!(request, MydiaRequest::RemoteControl(_)) {
        return do_send_request(conn, request).await;
    }

    let attempt = do_send_request(conn.clone(), request);
    if let Ok(result) = runtime::time::timeout(CONTROL_REQUEST_TIMEOUT, attempt).await {
        result
    } else {
        tracing::warn!(
            "Control request to {} unanswered after {}ms; closing the connection",
            conn.remote_id(),
            CONTROL_REQUEST_TIMEOUT.as_millis()
        );
        conn.close(0u32.into(), b"control request timed out");
        Err("control request timed out".to_string())
    }
}

/// The most `do_send_request` reads back from a peer. Requests stay capped
/// at 64 KiB in `serve::accept_streams`, but responses carry whole GraphQL
/// documents: a season with many subtitle tracks came to 254 KB on a real
/// library, and the old 64 KiB cap failed every such request with "stream too
/// long". The bound is only a guard against a misbehaving peer.
pub(crate) const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Send a request to a connected peer
async fn do_send_request(conn: Connection, request: MydiaRequest) -> Result<MydiaResponse, String> {
    // Open a bidirectional stream
    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| format!("Failed to open stream: {e}"))?;

    // Send the request
    let request_data =
        serde_cbor::to_vec(&request).map_err(|e| format!("Failed to encode request: {e}"))?;

    send.write_all(&request_data)
        .await
        .map_err(|e| format!("Failed to send request: {e}"))?;

    send.finish()
        .map_err(|e| format!("Failed to finish send: {e}"))?;

    // Read the response
    let response_data = recv
        .read_to_end(MAX_RESPONSE_BYTES)
        .await
        .map_err(|e| format!("Failed to read response: {e}"))?;

    let response: MydiaResponse = serde_cbor::from_slice(&response_data)
        .map_err(|e| format!("Failed to decode response: {e}"))?;

    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn stall_probe_returns_a_fast_answer_without_probing() {
        let probed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let p = probed.clone();
        let result = await_with_stall_probe(
            async { Ok::<_, String>(7) },
            move || {
                p.store(true, Ordering::SeqCst);
                async { Ok(()) }
            },
            std::time::Duration::from_millis(50),
            std::time::Duration::from_millis(50),
        )
        .await;
        assert_eq!(result, StallOutcome::Finished(Ok(7)));
        assert!(!probed.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn stall_probe_keeps_waiting_when_the_probe_answers() {
        let result = await_with_stall_probe(
            async {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                Ok::<_, String>(7)
            },
            || async { Ok(()) },
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(20),
        )
        .await;
        assert_eq!(result, StallOutcome::Finished(Ok(7)));
    }

    #[tokio::test]
    async fn stall_probe_reports_stalled_when_the_probe_times_out() {
        let result = await_with_stall_probe(
            std::future::pending::<Result<i32, String>>(),
            std::future::pending::<Result<(), String>>,
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(20),
        )
        .await;
        assert_eq!(result, StallOutcome::Stalled);
    }

    #[tokio::test]
    async fn stall_probe_reports_stalled_when_the_probe_errors() {
        let result = await_with_stall_probe(
            std::future::pending::<Result<i32, String>>(),
            || async { Err("connection lost".to_string()) },
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(20),
        )
        .await;
        assert_eq!(result, StallOutcome::Stalled);
    }

    #[tokio::test]
    async fn stall_probe_probes_again_and_catches_a_path_that_dies_later() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let result = await_with_stall_probe(
            std::future::pending::<Result<i32, String>>(),
            move || {
                let n = c.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n < 2 {
                        Ok(())
                    } else {
                        Err("connection lost".to_string())
                    }
                }
            },
            std::time::Duration::from_millis(10),
            std::time::Duration::from_millis(20),
        )
        .await;
        assert_eq!(result, StallOutcome::Stalled);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn stall_probe_returns_the_request_if_it_lands_while_probing() {
        let result = await_with_stall_probe(
            async {
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                Ok::<_, String>(7)
            },
            std::future::pending::<Result<(), String>>,
            std::time::Duration::from_millis(20),
            std::time::Duration::from_millis(200),
        )
        .await;
        assert_eq!(result, StallOutcome::Finished(Ok(7)));
    }
}
