//! Downloading, verifying and caching the compiled Cardigann engine, against
//! local servers only.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse as _;
use flate2::Compression;
use flate2::write::GzEncoder;
use mydia_db::Backend;
use mydia_indexers::cardigann::prowlarr::{Artifact, Delivery, DeliveryError};
use mydia_net::Client;
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use crate::common::{capture_logs, test_env};

const FILE_NAME: &str = "cardigann-new-linux-x86_64.cwasm";
const PIN: &str = r#"
guest = "00112233aabbccdd"
wasmtime = "51.0.0"
config = 3

[sha256]
linux-x86_64 = "1111111111111111111111111111111111111111111111111111111111111111"
macos-aarch64 = "2222222222222222222222222222222222222222222222222222222222222222"
"#;

/// Compresses badly enough to arrive in several chunks.
fn payload() -> Vec<u8> {
    let mut state = 7_u32;
    (0..300_000)
        .map(|_| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            state.to_be_bytes()[0]
        })
        .collect()
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

fn sha256(data: &[u8]) -> String {
    let mut hex = String::new();
    for byte in Sha256::digest(data) {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

/// Answers every request with `status` and `body`, counting them.
async fn serve(status: StatusCode, body: Vec<u8>) -> (String, Arc<AtomicUsize>) {
    let requests = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&requests);
    let router = Router::new().fallback(move || {
        counter.fetch_add(1, Ordering::SeqCst);
        let body = body.clone();
        async move { (status, body) }
    });
    (start(router).await, requests)
}

async fn start(router: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/engine.gz", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

/// Sends `response` to the first request, then closes the connection, or
/// holds it open.
async fn serve_raw(response: Vec<u8>, hold: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/engine.gz", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0_u8; 1024];
        let _ = socket.read(&mut request).await;
        socket.write_all(&response).await.unwrap();
        if hold {
            std::future::pending::<()>().await;
        }
    });
    url
}

async fn refused_url() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    format!("http://{}/engine.gz", listener.local_addr().unwrap())
}

fn delivery(url: &str, sha256: String, dir: &Path) -> Delivery {
    offline_delivery(url, sha256, dir, None)
}

fn offline_delivery(url: &str, sha256: String, dir: &Path, offline: Option<PathBuf>) -> Delivery {
    let artifact = Artifact {
        file_name: FILE_NAME.to_owned(),
        url: url.to_owned(),
        sha256,
    };
    Delivery::new(Client::direct(), artifact, dir.to_owned(), offline)
}

async fn ensure(delivery: &Delivery) -> Result<PathBuf, DeliveryError> {
    delivery.ensure(&|_, _| {}).await
}

/// The cache directory inside a temporary one, so that creating it is tested.
fn cache_dir(root: &TempDir) -> PathBuf {
    root.path().join("cardigann")
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn age(path: &Path, by: Duration) {
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - by).unwrap();
}

#[tokio::test]
async fn downloads_verifies_and_reports_progress() {
    let data = payload();
    let packed = gzip(&data);
    let length = packed.len() as u64;
    let (url, requests) = serve(StatusCode::OK, packed).await;
    let root = TempDir::new().unwrap();
    let dir = cache_dir(&root);
    let delivery = delivery(&url, sha256(&data), &dir);
    let calls = Mutex::new(Vec::new());

    let path = delivery
        .ensure(&|bytes, total| calls.lock().unwrap().push((bytes, total)))
        .await
        .unwrap();

    assert_eq!(path, dir.join(FILE_NAME));
    assert_eq!(sha256(&std::fs::read(&path).unwrap()), sha256(&data));
    assert_eq!(names(&dir), [FILE_NAME]);
    let calls = calls.into_inner().unwrap();
    assert_eq!(calls.last(), Some(&(length, Some(length))));
    assert!(calls.is_sorted_by(|a, b| a.0 < b.0));

    assert_eq!(ensure(&delivery).await.unwrap(), path);
    assert_eq!(requests.load(Ordering::SeqCst), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn only_this_account_can_read_the_cache() {
    use std::os::unix::fs::PermissionsExt as _;

    let data = payload();
    let (url, _) = serve(StatusCode::OK, gzip(&data)).await;
    let root = TempDir::new().unwrap();
    let dir = cache_dir(&root);
    let path = ensure(&delivery(&url, sha256(&data), &dir)).await.unwrap();

    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&path), 0o600);

    // A file that is already there needs a private directory just as much.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    ensure(&delivery(&url, sha256(&data), &dir)).await.unwrap();
    assert_eq!(mode(&dir), 0o700);
}

/// A download of 28 MB should not go unexplained.
#[tokio::test]
async fn an_unreadable_cached_file_is_logged() {
    let data = payload();
    let (url, _) = serve(StatusCode::OK, gzip(&data)).await;
    let warning = "could not read the file on disk";
    let root = TempDir::new().unwrap();
    let dir = cache_dir(&root);
    let (result, log) = capture_logs(ensure(&delivery(&url, sha256(&data), &dir))).await;
    result.unwrap();
    assert!(!log.contains(warning), "{log}");

    // A directory in the file's place cannot be read as one.
    std::fs::remove_file(dir.join(FILE_NAME)).unwrap();
    std::fs::create_dir(dir.join(FILE_NAME)).unwrap();
    let (result, log) = capture_logs(ensure(&delivery(&url, sha256(&data), &dir))).await;
    assert!(log.contains(warning), "{log}");
    let error = result.unwrap_err();
    assert!(matches!(error, DeliveryError::Write(_)), "{error:?}");
}

#[tokio::test]
async fn a_download_with_the_wrong_checksum_is_permanent() {
    let (url, _) = serve(StatusCode::OK, gzip(b"another engine")).await;
    let root = TempDir::new().unwrap();
    let dir = cache_dir(&root);

    let error = ensure(&delivery(&url, sha256(b"the engine"), &dir))
        .await
        .unwrap_err();

    assert!(
        matches!(error, DeliveryError::ChecksumMismatch(_)),
        "{error:?}"
    );
    assert!(error.permanent());
    assert!(names(&dir).is_empty());
}

#[tokio::test]
async fn a_truncated_download_is_retried_later() {
    let data = payload();
    let packed = gzip(&data);
    let half = &packed[..packed.len() / 2];
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
        packed.len()
    )
    .into_bytes();
    response.extend_from_slice(half);
    let cut_off = serve_raw(response, false).await;
    // Complete as far as HTTP can tell.
    let (short, _) = serve(StatusCode::OK, half.to_vec()).await;
    let (not_gzip, _) = serve(StatusCode::OK, b"<html>Sign in</html>".to_vec()).await;

    for url in [cut_off, short, not_gzip] {
        let root = TempDir::new().unwrap();
        let dir = cache_dir(&root);
        let error = ensure(&delivery(&url, sha256(&data), &dir))
            .await
            .unwrap_err();
        assert!(!error.permanent(), "{error:?}");
        assert!(names(&dir).is_empty());
    }
}

#[tokio::test]
async fn a_404_and_a_refused_connection_are_retried_later() {
    let (missing, _) = serve(StatusCode::NOT_FOUND, Vec::new()).await;
    let root = TempDir::new().unwrap();
    let dir = cache_dir(&root);

    let error = ensure(&delivery(&missing, sha256(b"x"), &dir))
        .await
        .unwrap_err();
    assert!(matches!(error, DeliveryError::Status(404)), "{error:?}");
    assert!(!error.permanent());

    let error = ensure(&delivery(&refused_url().await, sha256(b"x"), &dir))
        .await
        .unwrap_err();
    assert!(matches!(error, DeliveryError::Unreachable(_)), "{error:?}");
    assert!(!error.permanent());
    assert!(names(&dir).is_empty());
}

/// What people read on the settings page.
#[tokio::test]
async fn a_failure_is_told_in_plain_words() {
    let data = payload();
    let packed = gzip(&data);
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
        packed.len()
    );
    let cut_off = [head.as_bytes(), &packed[..packed.len() / 2]].concat();
    let refusing_proxy = serve_raw(b"HTTP/1.1 403 Forbidden\r\n\r\n".to_vec(), false).await;
    let missing_proxy = refused_url().await;
    let proxied = async |proxy: &str| {
        let env = test_env(Backend::Sqlite, &[("MYDIA_PROXY_URL", proxy)], "").await;
        Client::new(&env.config.current())
    };
    let site = "https://files.example.invalid/engine.gz".to_owned();
    let proxy_text = "The Prowlarr-based engine could not be downloaded, because the proxy or VPN \
                      is not available or refused the connection.";
    let damaged = "The downloaded file of the Prowlarr-based engine is damaged or incomplete.";
    let cases = [
        (
            Client::direct(),
            serve(StatusCode::NOT_FOUND, Vec::new()).await.0,
            "The server that has the Prowlarr-based engine answered with HTTP error 404.",
        ),
        (
            Client::direct(),
            refused_url().await,
            "The server that has the Prowlarr-based engine could not be reached.",
        ),
        (
            Client::direct(),
            serve_raw(cut_off, false).await,
            "The connection was lost while downloading the Prowlarr-based engine.",
        ),
        (
            Client::direct(),
            serve(StatusCode::OK, packed[..packed.len() / 2].to_vec())
                .await
                .0,
            damaged,
        ),
        (
            Client::direct(),
            serve(StatusCode::OK, b"<html>Sign in</html>".to_vec())
                .await
                .0,
            damaged,
        ),
        (
            Client::direct(),
            serve(StatusCode::OK, gzip(b"another engine")).await.0,
            "The file of the Prowlarr-based engine is damaged, or is not the one this version of \
             Mydia needs.",
        ),
        (proxied(&refusing_proxy).await, site.clone(), proxy_text),
        (proxied(&missing_proxy).await, site, proxy_text),
    ];
    let mut texts = Vec::new();
    for (net, url, text) in cases {
        let root = TempDir::new().unwrap();
        let artifact = Artifact {
            file_name: FILE_NAME.to_owned(),
            url,
            sha256: sha256(&data),
        };
        let error = ensure(&Delivery::new(net, artifact, cache_dir(&root), None))
            .await
            .unwrap_err();
        texts.push((error.to_string(), text));
    }

    // The system's reason, in its own words.
    let root = TempDir::new().unwrap();
    let missing = root.path().join("by-hand.cwasm");
    let offline = offline_delivery("", String::new(), root.path(), Some(missing));
    let file = root.path().join("file");
    std::fs::write(&file, b"").unwrap();
    let blocked = delivery("", String::new(), &file.join("cardigann"));
    if cfg!(unix) {
        texts.push((
            ensure(&blocked).await.unwrap_err().to_string(),
            "The file of the Prowlarr-based engine could not be written: Not a directory.",
        ));
        texts.push((
            ensure(&offline).await.unwrap_err().to_string(),
            "The file set in CARDIGANN_ENGINE_PATH could not be read: No such file or directory.",
        ));
    }
    let unknown = Artifact::from_pin(PIN, "freebsd", "x86_64").unwrap_err();
    texts.push((
        unknown.to_string(),
        "There is no Prowlarr-based engine for this platform (freebsd-x86_64).",
    ));
    texts.push((
        DeliveryError::NoPin.to_string(),
        "This build of Mydia has no Prowlarr-based engine.",
    ));
    texts.push((
        DeliveryError::Incompatible("compiled with wasmtime 1".to_owned()).to_string(),
        "The Prowlarr-based engine does not match this version of Mydia or this server's processor.",
    ));
    texts.retain(|(text, wanted)| text != wanted);
    assert!(texts.is_empty(), "{texts:#?}");
}

/// GitHub answers with a redirect to a signed URL.
#[tokio::test]
async fn follows_redirects_without_repeating_their_target() {
    let redirect_to = async |target: String| {
        start(Router::new().fallback(move || {
            let target = target.clone();
            async move { (StatusCode::FOUND, [(header::LOCATION, target)]).into_response() }
        }))
        .await
    };
    let data = payload();
    let (asset, _) = serve(StatusCode::OK, gzip(&data)).await;
    let root = TempDir::new().unwrap();
    let dir = cache_dir(&root);
    let url = redirect_to(format!("{asset}?sig=s3cret")).await;
    ensure(&delivery(&url, sha256(&data), &dir)).await.unwrap();
    std::fs::remove_file(dir.join(FILE_NAME)).unwrap();

    let (gone, _) = serve(StatusCode::FORBIDDEN, Vec::new()).await;
    let unusable = "The server that has the Prowlarr-based engine redirected the download too \
                    often, or to an address that cannot be used.";
    let mut wrong = Vec::new();
    for (target, wanted) in [
        (
            format!("{}?sig=s3cret", refused_url().await),
            "The server that has the Prowlarr-based engine could not be reached.",
        ),
        (
            format!("{gone}?sig=s3cret"),
            "The server that has the Prowlarr-based engine answered with HTTP error 403.",
        ),
        (
            "ftp://files.example.invalid/engine.gz?sig=s3cret".to_owned(),
            unusable,
        ),
        ("http://[bad/engine.gz?sig=s3cret".to_owned(), unusable),
        // Redirects to itself until the client gives up.
        ("/engine.gz?sig=s3cret".to_owned(), unusable),
    ] {
        let url = redirect_to(target.clone()).await;
        let error = ensure(&delivery(&url, sha256(&data), &dir))
            .await
            .unwrap_err();
        assert!(!error.permanent());
        if error.to_string() != wanted {
            wrong.push(format!("{target}: {error:?}"));
        }
        let text = format!("{error} {error:?}");
        assert!(!text.contains("sig"), "{target}: {text}");
        assert!(!text.contains("engine.gz"), "{target}: {text}");
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[tokio::test]
async fn a_dropped_download_leaves_no_part_file() {
    let data = payload();
    let packed = gzip(&data);
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
        packed.len()
    )
    .into_bytes();
    response.extend_from_slice(&packed[..packed.len() / 2]);
    let url = serve_raw(response, true).await;
    let root = TempDir::new().unwrap();
    let dir = cache_dir(&root);
    let delivery = delivery(&url, sha256(&data), &dir);
    let started = Arc::new(Notify::new());
    let signal = Arc::clone(&started);
    let download = tokio::spawn(async move {
        delivery
            .ensure(&move |_, _| signal.notify_one())
            .await
            .unwrap()
    });
    tokio::time::timeout(Duration::from_secs(10), started.notified())
        .await
        .unwrap();
    assert!(names(&dir)[0].starts_with(&format!("{FILE_NAME}.part-")));

    download.abort();

    tokio::time::timeout(Duration::from_secs(10), async {
        while !names(&dir).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_damaged_cached_file_is_replaced() {
    let data = payload();
    let (url, requests) = serve(StatusCode::OK, gzip(&data)).await;
    let root = TempDir::new().unwrap();
    let dir = cache_dir(&root);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join(FILE_NAME), b"damaged").unwrap();

    let path = ensure(&delivery(&url, sha256(&data), &dir)).await.unwrap();

    assert_eq!(sha256(&std::fs::read(path).unwrap()), sha256(&data));
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    assert_eq!(names(&dir), [FILE_NAME]);
}

#[tokio::test]
async fn an_unwritable_directory_is_a_write_error() {
    let (url, requests) = serve(StatusCode::OK, gzip(b"engine")).await;
    let root = TempDir::new().unwrap();
    let file = root.path().join("file");
    std::fs::write(&file, b"").unwrap();

    let error = ensure(&delivery(&url, sha256(b"engine"), &file.join("cardigann")))
        .await
        .unwrap_err();

    assert!(matches!(error, DeliveryError::Write(_)), "{error:?}");
    assert!(!error.permanent());
    // Nothing is downloaded that could not be kept.
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}

#[test]
fn an_empty_pin_and_an_unknown_platform_are_permanent() {
    let empty_pin = "guest = \"\"\nwasmtime = \"\"\nconfig = 0\n[sha256]\n";
    for pin in ["", empty_pin, "not toml"] {
        let error = Artifact::from_pin(pin, "linux", "x86_64").unwrap_err();
        assert!(matches!(error, DeliveryError::NoPin), "{error:?}");
        assert!(error.permanent());
    }
    let error = Artifact::from_pin(PIN, "freebsd", "x86_64").unwrap_err();
    assert!(
        matches!(&error, DeliveryError::UnsupportedPlatform(platform) if platform == "freebsd-x86_64")
    );
    assert!(error.permanent());
}

#[test]
fn a_pin_names_the_release_asset() {
    let artifact = Artifact::from_pin(PIN, "macos", "aarch64").unwrap();
    let name = "cardigann-00112233aabbccdd-wasmtime51.0.0-cfg3-macos-aarch64.cwasm";
    assert_eq!(artifact.file_name, name);
    assert_eq!(
        artifact.url,
        format!(
            "https://github.com/getmydia/mydia/releases/download/\
             cardigann-cwasm-00112233aabbccdd-wasmtime51.0.0-cfg3/{name}.gz"
        )
    );
    assert_eq!(artifact.sha256, "2".repeat(64));
}

#[test]
fn every_released_platform_is_pinned() {
    let pin = include_str!("../../../shared/cardigann_guest/ARTIFACT.toml");
    for (os, arch) in [
        ("linux", "x86_64"),
        ("linux", "aarch64"),
        ("macos", "aarch64"),
        ("windows", "x86_64"),
    ] {
        Artifact::from_pin(pin, os, arch).unwrap();
    }
}

#[tokio::test]
async fn an_offline_file_is_verified_and_never_deleted() {
    let data = payload();
    let (url, requests) = serve(StatusCode::OK, gzip(&data)).await;
    let root = TempDir::new().unwrap();
    let dir = cache_dir(&root);
    std::fs::create_dir(&dir).unwrap();
    // In the cache directory and named like a leftover: the hardest place.
    let offline = dir.join("cardigann-by-hand.cwasm");
    std::fs::write(&offline, &data).unwrap();
    let delivery = offline_delivery(&url, sha256(&data), &dir, Some(offline.clone()));

    assert_eq!(ensure(&delivery).await.unwrap(), offline);

    std::fs::write(&offline, b"another engine").unwrap();
    let error = ensure(&delivery).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "The file set in CARDIGANN_ENGINE_PATH is damaged, or is not the Prowlarr-based engine \
         this version of Mydia needs."
    );
    assert_eq!(error.cause(), Some("cardigann-by-hand.cwasm"));
    assert!(error.permanent());
    delivery.prune();
    assert_eq!(delivery.cache_bytes().unwrap(), None);
    delivery.delete_cache().unwrap();
    assert!(offline.exists());

    // A mount can still appear, so this one is worth another try.
    std::fs::remove_file(&offline).unwrap();
    let error = ensure(&delivery).await.unwrap_err();
    assert!(!error.permanent(), "{error:?}");
    let text = error.to_string();
    assert!(!text.contains(&*dir.to_string_lossy()), "{text}");
    assert_eq!(requests.load(Ordering::SeqCst), 0);
}

#[test]
fn prune_keeps_the_current_file() {
    let root = TempDir::new().unwrap();
    let dir = root.path();
    let old_part = "cardigann-old.cwasm.part-aaaaaa";
    let fresh_part = "cardigann-old.cwasm.part-bbbbbb";
    for name in [
        FILE_NAME,
        "cardigann-old.wasm",
        "cardigann-old.cwasm",
        "cardigann-old.cwasm.sha256",
        old_part,
        fresh_part,
        "unrelated.txt",
    ] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    age(&dir.join(old_part), Duration::from_hours(2));
    age(&dir.join(FILE_NAME), Duration::from_hours(2));

    delivery("http://127.0.0.1:1/", sha256(b"x"), dir).prune();

    assert_eq!(names(dir), [FILE_NAME, fresh_part, "unrelated.txt"]);
}

#[test]
fn deleting_the_cache_leaves_other_files() {
    let root = TempDir::new().unwrap();
    let dir = cache_dir(&root);
    let delivery = delivery("http://127.0.0.1:1/", sha256(b"x"), &dir);
    assert_eq!(delivery.cache_bytes().unwrap(), None);
    delivery.delete_cache().unwrap();

    // A directory that cannot be read may hold any number of them.
    std::fs::write(&dir, b"in its place").unwrap();
    let error = delivery.cache_bytes().unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotADirectory);
    std::fs::remove_file(&dir).unwrap();

    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join(FILE_NAME), b"12345").unwrap();
    std::fs::write(dir.join("cardigann-old.wasm"), b"123").unwrap();
    std::fs::write(dir.join("unrelated.txt"), b"1").unwrap();
    assert_eq!(delivery.cache_bytes().unwrap(), Some(8));
    // Another server may still be downloading this one.
    let part = dir.join("cardigann-new.cwasm.part-aaaaaa");
    std::fs::write(&part, b"1234567").unwrap();
    assert_eq!(delivery.cache_bytes().unwrap(), Some(8));
    age(&part, Duration::from_hours(2));
    assert_eq!(delivery.cache_bytes().unwrap(), Some(15));
    delivery.delete_cache().unwrap();
    assert_eq!(names(&dir), ["unrelated.txt"]);
    assert_eq!(delivery.cache_bytes().unwrap(), None);

    std::fs::remove_file(dir.join("unrelated.txt")).unwrap();
    std::fs::write(dir.join(FILE_NAME), b"12345").unwrap();
    delivery.delete_cache().unwrap();
    assert!(!dir.exists());
}
