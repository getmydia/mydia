//! S3-compatible object storage (`Mydia.Storage.S3`) over `object_store`
//! (`AmazonS3`, SigV4 with ring, reqwest with rustls). Requests go direct
//! (never through the outbound proxy), like Elixir's `:direct` egress.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::http::Method;
use futures::{StreamExt as _, TryStreamExt as _};
use object_store::aws::{AmazonS3, AmazonS3Builder};
use object_store::client::{HttpError, HttpErrorKind};
use object_store::path::Path as ObjectPath;
use object_store::signer::Signer as _;
use object_store::{
    BackoffConfig, ClientOptions, GetOptions, GetRange, ObjectStore as _, ObjectStoreExt as _,
    PutMode, PutOptions, PutPayload, RetryConfig,
};

use super::backends::BackendConfig;
use super::{ByteStream, Entry, StorageError, StorageErrorKind, TRASH_DIR_NAME};

/// Presigned URLs live 12 hours, minted per ffmpeg (re)start.
const PRESIGN: Duration = Duration::from_secs(12 * 60 * 60);
/// Ordinary requests (Elixir: 30 s receive timeout, 3 transient retries).
const TIMEOUT: Duration = Duration::from_secs(30);
/// Copies the provider answers only when done.
const LONG_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Mode {
    /// 30 s, retried.
    Normal,
    /// 10 min, retried (copies, uploads).
    Long,
    /// No total timeout and no retries: a body read by a caller that may
    /// take hours, where a retry would replay bytes already consumed.
    Stream,
}

type Clients = HashMap<(BackendConfig, Mode), Arc<AmazonS3>>;

static CLIENTS: LazyLock<Mutex<Clients>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// `Request.check/1`: an endpoint must be a plain `http(s)://host[:port]`.
fn check(b: &BackendConfig) -> Result<(), StorageError> {
    let url = b.endpoint_url();
    let parsed = url::Url::parse(&url).ok();
    let ok = parsed.as_ref().is_some_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && u.host_str().is_some_and(|h| !h.is_empty())
            && u.username().is_empty()
            && u.password().is_none()
    });
    if ok {
        Ok(())
    } else {
        Err(StorageError::new(
            StorageErrorKind::Misconfigured,
            format!("invalid endpoint for storage backend {}", b.name),
        ))
    }
}

/// rustls needs a process-wide crypto provider; this build carries ring only.
fn install_crypto_provider() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // Err means another provider is already installed, which serves too.
        #[allow(deprecated, reason = "the ring provider the rest of the binary uses")]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn client(b: &BackendConfig, mode: Mode) -> Result<Arc<AmazonS3>, StorageError> {
    check(b)?;
    install_crypto_provider();
    let key = (b.clone(), mode);
    if let Ok(clients) = CLIENTS.lock()
        && let Some(client) = clients.get(&key)
    {
        return Ok(client.clone());
    }
    let mut endpoint = b.endpoint_url();
    if !b.path_style
        && let Ok(mut url) = url::Url::parse(&endpoint)
        && let Some(host) = url.host_str().map(str::to_owned)
        && url.set_host(Some(&format!("{}.{host}", b.bucket))).is_ok()
    {
        endpoint = url.as_str().trim_end_matches('/').to_owned();
    }
    let options = ClientOptions::new()
        .with_allow_http(true)
        .with_connect_timeout(CONNECT_TIMEOUT)
        .with_user_agent(
            format!("mydia/{}", env!("CARGO_PKG_VERSION"))
                .parse()
                .map_err(|_| misconfigured(b))?,
        );
    let (options, retry) = match mode {
        Mode::Normal => (options.with_timeout(TIMEOUT), retries(3)),
        Mode::Long => (options.with_timeout(LONG_TIMEOUT), retries(3)),
        Mode::Stream => (options.with_timeout_disabled(), retries(0)),
    };
    let store = AmazonS3Builder::new()
        .with_bucket_name(&b.bucket)
        .with_region(&b.region)
        .with_access_key_id(&b.access_key_id)
        .with_secret_access_key(&b.secret_access_key)
        .with_endpoint(endpoint)
        .with_virtual_hosted_style_request(!b.path_style)
        .with_client_options(options)
        .with_retry(retry)
        .build()
        .map_err(|_| misconfigured(b))?;
    let store = Arc::new(store);
    if let Ok(mut clients) = CLIENTS.lock() {
        clients.insert(key, store.clone());
    }
    Ok(store)
}

fn retries(max: usize) -> RetryConfig {
    RetryConfig {
        backoff: BackoffConfig::default(),
        max_retries: max,
        retry_timeout: Duration::from_secs(60),
    }
}

fn misconfigured(b: &BackendConfig) -> StorageError {
    StorageError::new(
        StorageErrorKind::Misconfigured,
        format!("invalid configuration for storage backend {}", b.name),
    )
}

fn path(key: &str, what: &str) -> Result<ObjectPath, StorageError> {
    ObjectPath::parse(key).map_err(|_| {
        StorageError::new(
            StorageErrorKind::Misconfigured,
            format!("malformed storage path {what}"),
        )
    })
}

/// `Request.map_error/2`.
fn map_err(e: &object_store::Error, what: &str) -> StorageError {
    use object_store::Error as E;
    match e {
        E::NotFound { .. } => {
            StorageError::new(StorageErrorKind::NotFound, format!("not found: {what}"))
        }
        E::PermissionDenied { .. } | E::Unauthenticated { .. } => StorageError::new(
            StorageErrorKind::Forbidden,
            format!("access denied: {what}"),
        ),
        E::AlreadyExists { .. } | E::Precondition { .. } => {
            StorageError::new(StorageErrorKind::Exists, format!("already exists: {what}"))
        }
        other => {
            if transport_failure(other) {
                StorageError::new(
                    StorageErrorKind::Unreachable,
                    format!("cannot reach storage for {what}"),
                )
            } else {
                tracing::debug!(error = %super::redact_text(&other.to_string()), "S3 request failed");
                StorageError::new(StorageErrorKind::Provider, format!("S3 error for {what}"))
            }
        }
    }
}

/// Whether a connect, timeout or aborted request is behind `e`.
fn transport_failure(e: &object_store::Error) -> bool {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = source {
        if let Some(http) = err.downcast_ref::<HttpError>() {
            return matches!(
                http.kind(),
                HttpErrorKind::Connect | HttpErrorKind::Timeout | HttpErrorKind::Interrupted
            );
        }
        source = err.source();
    }
    false
}

pub(super) async fn validate(b: &BackendConfig, prefix: &str) -> Result<(), StorageError> {
    let store = client(b, Mode::Normal)?;
    let what = format!("s3://{}/{prefix}", b.name);
    let prefix_path = prefix_path(prefix, &what)?;
    let mut listing = store.list(prefix_path.as_ref());
    match listing.next().await {
        None | Some(Ok(_)) => Ok(()),
        Some(Err(e)) => Err(map_err(&e, &what)),
    }
}

fn prefix_path(prefix: &str, what: &str) -> Result<Option<ObjectPath>, StorageError> {
    let trimmed = prefix.trim_end_matches('/');
    if trimmed.is_empty() {
        Ok(None)
    } else {
        path(trimmed, what).map(Some)
    }
}

/// Every object under `prefix` (`delimited`: only those directly in it),
/// trash keys left out of a full walk.
pub(super) async fn list(
    b: &BackendConfig,
    prefix: &str,
    delimited: bool,
) -> Result<Vec<Entry>, StorageError> {
    let store = client(b, Mode::Normal)?;
    let what = format!("s3://{}/{prefix}", b.name);
    let prefix_path = prefix_path(prefix, &what)?;
    let objects = if delimited {
        store
            .list_with_delimiter(prefix_path.as_ref())
            .await
            .map_err(|e| map_err(&e, &what))?
            .objects
    } else {
        store
            .list(prefix_path.as_ref())
            .try_collect::<Vec<_>>()
            .await
            .map_err(|e| map_err(&e, &what))?
    };
    Ok(objects
        .into_iter()
        .map(|meta| {
            let key = meta.location.to_string();
            Entry {
                relative_path: key.strip_prefix(prefix).unwrap_or(&key).to_owned(),
                size: meta.size,
                mtime: chrono::DateTime::from_timestamp(meta.last_modified.timestamp(), 0)
                    .unwrap_or(meta.last_modified),
            }
        })
        .filter(|e| delimited || !e.relative_path.split('/').any(|s| s == TRASH_DIR_NAME))
        .collect())
}

pub(super) async fn ls(b: &BackendConfig, prefix: &str) -> Result<Vec<String>, StorageError> {
    Ok(list(b, prefix, true)
        .await?
        .into_iter()
        .map(|e| e.relative_path)
        .collect())
}

pub(super) async fn stat(
    b: &BackendConfig,
    key: &str,
    rel: &str,
    what: &str,
) -> Result<Entry, StorageError> {
    let store = client(b, Mode::Normal)?;
    let meta = store
        .head(&path(key, what)?)
        .await
        .map_err(|e| map_err(&e, what))?;
    Ok(Entry {
        relative_path: rel.to_owned(),
        size: meta.size,
        mtime: chrono::DateTime::from_timestamp(meta.last_modified.timestamp(), 0)
            .unwrap_or(meta.last_modified),
    })
}

pub(super) async fn presign(
    b: &BackendConfig,
    key: &str,
    what: &str,
) -> Result<String, StorageError> {
    let store = client(b, Mode::Normal)?;
    store
        .signed_url(Method::GET, &path(key, what)?, PRESIGN)
        .await
        .map(|url| url.to_string())
        .map_err(|e| map_err(&e, what))
}

pub(super) async fn stream_range(
    b: &BackendConfig,
    key: &str,
    what: &str,
    offset: u64,
    length: u64,
) -> Result<ByteStream, StorageError> {
    if length == 0 {
        return Ok(Box::pin(futures::stream::empty()));
    }
    let store = client(b, Mode::Stream)?;
    let options = GetOptions {
        range: Some(GetRange::Bounded(offset..offset + length)),
        ..GetOptions::default()
    };
    let result = store
        .get_opts(&path(key, what)?, options)
        .await
        .map_err(|e| map_err(&e, what))?;
    let display = what.to_owned();
    let body = result.into_stream();
    // At most `length` bytes reach the caller, and a body that ends short is
    // a provider fault, not a smaller success.
    let stream = futures::stream::unfold((body, 0_u64, false), move |(mut body, seen, done)| {
        let display = display.clone();
        async move {
            if done {
                return None;
            }
            match body.next().await {
                Some(Ok(mut chunk)) => {
                    let remaining = length - seen;
                    let chunk_len = chunk.len() as u64;
                    if chunk_len >= remaining {
                        chunk.truncate(usize::try_from(remaining).unwrap_or(usize::MAX));
                        Some((Ok(chunk), (body, length, true)))
                    } else {
                        Some((Ok(chunk), (body, seen + chunk_len, false)))
                    }
                }
                Some(Err(e)) => Some((Err(map_err(&e, &display)), (body, seen, true))),
                None if seen < length => Some((
                    Err(StorageError::new(
                        StorageErrorKind::Provider,
                        format!("unexpected end of stream for {display}"),
                    )),
                    (body, seen, true),
                )),
                None => None,
            }
        }
    });
    Ok(Box::pin(stream))
}

pub(super) async fn put(
    b: &BackendConfig,
    key: &str,
    payload: PutPayload,
    exclusive: bool,
    what: &str,
) -> Result<(), StorageError> {
    let store = client(b, Mode::Long)?;
    let options = PutOptions {
        mode: if exclusive {
            PutMode::Create
        } else {
            PutMode::Overwrite
        },
        ..PutOptions::default()
    };
    store
        .put_opts(&path(key, what)?, payload, options)
        .await
        .map(|_| ())
        .map_err(|e| map_err(&e, what))
}

/// Up to 64 MiB a single PUT; above it a multipart upload of 64 MiB parts.
pub(super) async fn put_file(
    b: &BackendConfig,
    key: &str,
    local: &std::path::Path,
    what: &str,
) -> Result<(), StorageError> {
    use object_store::WriteMultipart;
    use tokio::io::AsyncReadExt as _;
    const PART: usize = 64 * 1024 * 1024;
    let display = local.display().to_string();
    let meta = tokio::fs::metadata(local)
        .await
        .map_err(|e| StorageError::from_io(&e, &display))?;
    if meta.len() <= PART as u64 {
        let data = tokio::fs::read(local)
            .await
            .map_err(|e| StorageError::from_io(&e, &display))?;
        return put(b, key, data.into(), false, what).await;
    }
    let store = client(b, Mode::Long)?;
    let upload = store
        .put_multipart(&path(key, what)?)
        .await
        .map_err(|e| map_err(&e, what))?;
    let mut writer = WriteMultipart::new_with_chunk_size(upload, PART);
    let mut file = tokio::fs::File::open(local)
        .await
        .map_err(|e| StorageError::from_io(&e, &display))?;
    let mut buf = vec![0_u8; 8 * 1024 * 1024];
    loop {
        let n = match file.read(&mut buf).await {
            Ok(n) => n,
            Err(e) => {
                let _ = writer.abort().await;
                return Err(StorageError::from_io(&e, &display));
            }
        };
        if n == 0 {
            break;
        }
        if let Err(e) = writer.wait_for_capacity(4).await {
            return Err(map_err(&e, what));
        }
        writer.write(&buf[..n]);
    }
    writer
        .finish()
        .await
        .map(|_| ())
        .map_err(|e| map_err(&e, what))
}

pub(super) async fn copy(
    b: &BackendConfig,
    from: &str,
    to: &str,
    what: &str,
) -> Result<(), StorageError> {
    let store = client(b, Mode::Long)?;
    store
        .copy(&path(from, what)?, &path(to, what)?)
        .await
        .map_err(|e| map_err(&e, what))
}

/// Deleting a missing object is `Ok` (S3 answers 204 either way).
pub(super) async fn delete(b: &BackendConfig, key: &str, what: &str) -> Result<(), StorageError> {
    let store = client(b, Mode::Normal)?;
    match store.delete(&path(key, what)?).await {
        Ok(()) => Ok(()),
        Err(object_store::Error::NotFound { .. }) => Ok(()),
        Err(e) => Err(map_err(&e, what)),
    }
}

pub(super) async fn delete_prefix(b: &BackendConfig, prefix: &str) -> Result<(), StorageError> {
    let store = client(b, Mode::Normal)?;
    let what = format!("s3://{}/{prefix}", b.name);
    let prefix_path = prefix_path(prefix, &what)?;
    let locations = store
        .list(prefix_path.as_ref())
        .map_ok(|meta| meta.location)
        .boxed();
    store
        .delete_stream(locations)
        .try_collect::<Vec<_>>()
        .await
        .map(|_| ())
        .map_err(|e| map_err(&e, &what))
}
