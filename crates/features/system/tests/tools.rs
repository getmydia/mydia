//! Media tool provisioning: the `ToolsProvisioner` against local archives,
//! status sources, and the admin `/api/v1/system/tools*` routes. No test
//! reaches the network or downloads a pinned upstream build.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::io::Write as _;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::routing::get;
use chrono::{DateTime, Utc};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_core::paths::to_stored;
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_events::tools::MediaToolsChanged;
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, api_router};
use mydia_media::{ToolName, find_tool_with};
use mydia_system::SystemFeature;
use mydia_system::tools::lookup_from_config;
use mydia_system::tools::manifest::{ArchiveKind, PinnedArtifact};
use mydia_system::tools::provisioner::{ToolStatus, ToolsProvisioner, ToolsStatus};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tower::ServiceExt as _;
use uuid::Uuid;

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let mut out = String::with_capacity(64);
    for byte in hasher.finalize() {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn zip_bytes(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, body) in entries {
        writer
            .start_file(name.clone(), zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(body).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn tar_gz_bytes(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (name, body) in entries {
        if name.contains("..") {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(tar::EntryType::Regular);
            {
                let old = header.as_old_mut();
                old.name.fill(0);
                old.name[..name.len()].copy_from_slice(name.as_bytes());
            }
            header.set_cksum();
            builder.append(&header, body.as_slice()).unwrap();
        } else {
            let mut header = tar::Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            header.set_entry_type(tar::EntryType::Regular);
            builder
                .append_data(&mut header, name.clone(), body.as_slice())
                .unwrap();
        }
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn archive_entries(binary: &str, body: &[u8]) -> Vec<(String, Vec<u8>)> {
    vec![
        ("bundle/README.txt".to_owned(), b"notes".to_vec()),
        ("../evil".to_owned(), b"escape".to_vec()),
        (format!("bundle/bin/{binary}"), body.to_vec()),
    ]
}

fn pinned(
    tools: &'static [ToolName],
    version: &'static str,
    url: String,
    sha256: String,
    kind: ArchiveKind,
) -> PinnedArtifact {
    PinnedArtifact {
        tools,
        version,
        url: Box::leak(url.into_boxed_str()),
        sha256: Box::leak(sha256.into_boxed_str()),
        kind,
    }
}

/// Serves each `(path, bytes, delay)` on a local port; returns the base URL
/// and one request counter per route.
async fn serve(
    endpoints: Vec<(&'static str, Vec<u8>, Option<Duration>)>,
) -> (String, Vec<Arc<AtomicUsize>>) {
    let mut router = Router::new();
    let mut counters = Vec::new();
    for (path, bytes, delay) in endpoints {
        let hits = Arc::new(AtomicUsize::new(0));
        counters.push(Arc::clone(&hits));
        let bytes = Arc::new(bytes);
        router = router.route(
            path,
            get(move || {
                let bytes = Arc::clone(&bytes);
                let hits = Arc::clone(&hits);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    if let Some(delay) = delay {
                        tokio::time::sleep(delay).await;
                    }
                    (StatusCode::OK, (*bytes).clone())
                }
            }),
        );
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (format!("http://127.0.0.1:{port}"), counters)
}

/// Serves one raw HTTP/1.1 answer that promises more bytes than it sends,
/// then closes the connection.
async fn serve_truncated_download() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0_u8; 1024];
        let _ = socket.read(&mut request).await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4096\r\n\r\npartial-")
            .await
            .unwrap();
        let _ = socket.shutdown().await;
    });
    format!("http://127.0.0.1:{port}/ffmpeg.zip")
}

async fn load_config(test_db: &TestDb, env: &[(&str, &str)]) -> ConfigHandle {
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect(),
    };
    ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts)
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    data_dir: PathBuf,
    bin_dir: PathBuf,
    db: TestDb,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let data_dir = root.join("data");
        let bin_dir = root.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
        Self {
            _dir: dir,
            root,
            data_dir,
            bin_dir,
            db,
        }
    }

    async fn config(&self, auto: bool, extra: &[(&str, &str)]) -> ConfigHandle {
        let data = self.data_dir.to_string_lossy().into_owned();
        let bin = self.bin_dir.to_string_lossy().into_owned();
        let auto = if auto { "true" } else { "false" };
        let mut env = vec![
            ("MYDIA_DATA_DIR", data.as_str()),
            ("PATH", bin.as_str()),
            ("MYDIA_TOOLS_AUTO_PROVISION", auto),
        ];
        env.extend_from_slice(extra);
        load_config(&self.db, &env).await
    }

    async fn provisioner(
        &self,
        manifest: Vec<PinnedArtifact>,
        auto: bool,
    ) -> (ConfigHandle, Arc<ToolsProvisioner>) {
        let config = self.config(auto, &[]).await;
        let manifest: Arc<[PinnedArtifact]> = manifest.into();
        let provisioner = Arc::new(ToolsProvisioner::with_manifest(
            config.clone(),
            manifest,
            EventBus::new(16),
        ));
        (config, provisioner)
    }

    fn tools_dir(&self) -> PathBuf {
        self.data_dir.join("tools")
    }
}

fn tool<'a>(status: &'a ToolsStatus, name: &str) -> &'a ToolStatus {
    status
        .tools
        .iter()
        .find(|tool| tool.name == name)
        .unwrap_or_else(|| {
            panic!(
                "no {name} tool in {}",
                serde_json::to_string(status).unwrap()
            )
        })
}

async fn wait_until<F>(provisioner: &ToolsProvisioner, mut done: F) -> ToolsStatus
where
    F: FnMut(&ToolsStatus) -> bool,
{
    for _ in 0..240 {
        let status = provisioner.status();
        if done(&status) {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "timed out waiting: {}",
        serde_json::to_string(&provisioner.status()).unwrap()
    );
}

fn make_executable(path: &Path, content: &[u8]) {
    std::fs::write(path, content).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The status reports a tool ready as soon as its binary is renamed, before
/// the download archive is removed; wait for the cleanup to finish.
async fn wait_for_dir(dir: &Path, expected: &[String]) {
    for _ in 0..200 {
        if names_in(dir) == expected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("unexpected files in {}: {:?}", dir.display(), names_in(dir));
}

/// Asserts a found tool's path. Windows spells the extension as `PATHEXT`
/// does (`.EXE`), so its case does not count there.
fn assert_found_at(found: Option<&str>, expected: &Path) {
    let expected = to_stored(expected);
    let matches = found.is_some_and(|found| {
        if cfg!(windows) {
            found.eq_ignore_ascii_case(&expected)
        } else {
            found == expected
        }
    });
    assert!(matches, "found {found:?}, expected {expected}");
}

#[tokio::test]
async fn downloads_extracts_and_renames_into_the_tools_dir() {
    let fixture = Fixture::new().await;
    let binary = ToolName::Ffmpeg.binary_name();
    let body = b"fake-ffmpeg-binary";
    let archive = zip_bytes(&archive_entries(binary, body));
    let sha = sha256_hex(&archive);
    let (base, hits) = serve(vec![("/ffmpeg.zip", archive, None)]).await;
    let manifest = vec![pinned(
        &[ToolName::Ffmpeg],
        "9.1",
        format!("{base}/ffmpeg.zip"),
        sha,
        ArchiveKind::Zip,
    )];
    let (config, provisioner) = fixture.provisioner(manifest, true).await;

    let initial = provisioner.status();
    assert!(initial.auto_provision);
    assert_eq!(initial.tools_dir, to_stored(&fixture.tools_dir()));
    assert_eq!(tool(&initial, "ffmpeg").state, "missing");
    assert_eq!(tool(&initial, "ffmpeg").version.as_deref(), Some("9.1"));
    assert_eq!(hits[0].load(Ordering::SeqCst), 0);

    let status = provisioner.retry();
    assert!(status.auto_provision);
    let status = wait_until(&provisioner, |status| {
        tool(status, "ffmpeg").state == "ready"
    })
    .await;
    let ffmpeg = tool(&status, "ffmpeg");
    assert_eq!(tool(&status, "ffmpeg").version.as_deref(), Some("9.1"));
    assert_eq!(ffmpeg.source.as_deref(), Some("provisioned"));
    assert_found_at(ffmpeg.path.as_deref(), &fixture.tools_dir().join(binary));
    assert!(ffmpeg.error.is_none());
    assert_eq!(hits[0].load(Ordering::SeqCst), 1);

    let installed = fixture.tools_dir().join(binary);
    assert_eq!(std::fs::read(&installed).unwrap(), body);
    wait_for_dir(&fixture.tools_dir(), &[binary.to_owned()]).await;
    assert!(!fixture.root.join("evil").exists());
    assert!(!fixture.tools_dir().join("evil").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&installed).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    // The configured lookup resolves the provisioned copy ahead of PATH.
    let lookup = lookup_from_config(&config.current());
    assert_eq!(lookup.tools_dir, fixture.tools_dir());
    let path = std::env::join_paths([&fixture.bin_dir]).unwrap();
    let found = find_tool_with("ffmpeg", Some(&lookup), &path, None);
    assert_found_at(found.as_deref().map(to_stored).as_deref(), &installed);
}

#[tokio::test]
async fn partial_download_failure_cleans_temp_and_keeps_existing_tools() {
    let fixture = Fixture::new().await;
    let ffmpeg = ToolName::Ffmpeg.binary_name();
    let ffprobe = ToolName::Ffprobe.binary_name();
    let tools_dir = fixture.tools_dir();
    std::fs::create_dir_all(&tools_dir).unwrap();
    make_executable(&tools_dir.join(ffmpeg), b"old-ffmpeg");
    let url = serve_truncated_download().await;
    let manifest = vec![pinned(
        &[ToolName::Ffprobe],
        "9.1",
        url,
        "0".repeat(64),
        ArchiveKind::Zip,
    )];
    let (_config, provisioner) = fixture.provisioner(manifest, true).await;

    provisioner.retry();
    let status = wait_until(&provisioner, |status| {
        tool(status, "ffprobe").state == "failed"
    })
    .await;
    let ffprobe_status = tool(&status, "ffprobe");
    assert_eq!(ffprobe_status.source, None);
    assert_eq!(ffprobe_status.path, None);
    let error = ffprobe_status.error.as_deref().unwrap();
    assert!(error.contains("download failed"), "{error}");
    let ffmpeg_status = tool(&status, "ffmpeg");
    assert_eq!(ffmpeg_status.state, "ready");
    assert_eq!(ffmpeg_status.source.as_deref(), Some("provisioned"));
    wait_for_dir(&tools_dir, &[ffmpeg.to_owned()]).await;
    assert_eq!(
        std::fs::read(tools_dir.join(ffmpeg)).unwrap(),
        b"old-ffmpeg"
    );
    assert!(!tools_dir.join(ffprobe).exists());
}

#[tokio::test]
async fn provisioning_sweeps_crash_orphaned_downloads_and_keeps_real_tools() {
    let fixture = Fixture::new().await;
    let ffmpeg = ToolName::Ffmpeg.binary_name();
    let ffprobe = ToolName::Ffprobe.binary_name();
    let tools_dir = fixture.tools_dir();
    std::fs::create_dir_all(&tools_dir).unwrap();
    make_executable(&tools_dir.join(ffmpeg), b"old-ffmpeg");
    // What a run killed mid-download leaves behind.
    let stale_zip = format!(".download-0-{}.zip", Uuid::new_v4().simple());
    let stale_tar = format!(".download-1-{}.tar.gz", Uuid::new_v4().simple());
    std::fs::write(tools_dir.join(&stale_zip), b"partial-zip").unwrap();
    std::fs::write(tools_dir.join(&stale_tar), b"partial-tar").unwrap();
    // Look-alikes the sweep must leave alone.
    let directory = format!(".download-2-{}.zip", Uuid::new_v4().simple());
    std::fs::create_dir(tools_dir.join(&directory)).unwrap();
    let unrelated = ".download-notes.txt".to_owned();
    std::fs::write(tools_dir.join(&unrelated), b"keep").unwrap();

    let body = b"fake-ffprobe-binary";
    let archive = zip_bytes(&archive_entries(ffprobe, body));
    let sha = sha256_hex(&archive);
    let (base, hits) = serve(vec![("/ffprobe.zip", archive, None)]).await;
    let manifest = vec![pinned(
        &[ToolName::Ffprobe],
        "9.1",
        format!("{base}/ffprobe.zip"),
        sha,
        ArchiveKind::Zip,
    )];
    let (_config, provisioner) = fixture.provisioner(manifest, true).await;

    provisioner.start_boot();
    wait_until(&provisioner, |status| {
        tool(status, "ffprobe").state == "ready"
    })
    .await;
    assert_eq!(hits[0].load(Ordering::SeqCst), 1);

    let mut expected = vec![directory, unrelated, ffmpeg.to_owned(), ffprobe.to_owned()];
    expected.sort();
    wait_for_dir(&tools_dir, &expected).await;
    assert_eq!(
        std::fs::read(tools_dir.join(ffmpeg)).unwrap(),
        b"old-ffmpeg"
    );
    assert_eq!(std::fs::read(tools_dir.join(ffprobe)).unwrap(), body);
}

#[tokio::test]
async fn provisioning_success_and_config_reload_announce_tools_changed() {
    let fixture = Fixture::new().await;
    let binary = ToolName::Ffmpeg.binary_name();
    let archive = zip_bytes(&archive_entries(binary, b"fake-ffmpeg"));
    let sha = sha256_hex(&archive);
    let (base, _hits) = serve(vec![("/ffmpeg.zip", archive, None)]).await;
    let manifest: Arc<[PinnedArtifact]> = vec![pinned(
        &[ToolName::Ffmpeg],
        "9.1",
        format!("{base}/ffmpeg.zip"),
        sha,
        ArchiveKind::Zip,
    )]
    .into();
    let config = fixture.config(true, &[]).await;
    let events = EventBus::new(16);
    let mut changes = events.subscribe::<MediaToolsChanged>();
    let provisioner = Arc::new(ToolsProvisioner::with_manifest(
        config.clone(),
        manifest,
        events.clone(),
    ));

    provisioner.start_boot();
    let status = wait_until(&provisioner, |status| {
        tool(status, "ffmpeg").state == "ready"
    })
    .await;
    assert_eq!(
        tool(&status, "ffmpeg").source.as_deref(),
        Some("provisioned")
    );
    tokio::time::timeout(Duration::from_secs(5), changes.recv())
        .await
        .expect("provisioning announces the tool change")
        .expect("event received");

    provisioner.on_config_reload(&config.current());
    tokio::time::timeout(Duration::from_secs(5), changes.recv())
        .await
        .expect("a config reload announces the tool lookup change")
        .expect("event received");
}

#[tokio::test]
async fn sha256_mismatch_is_failed_and_leaves_no_binary_or_temp() {
    let fixture = Fixture::new().await;
    let binary = ToolName::Ffmpeg.binary_name();
    let archive = zip_bytes(&archive_entries(binary, b"untrusted"));
    let (base, hits) = serve(vec![("/ffmpeg.zip", archive, None)]).await;
    let manifest = vec![pinned(
        &[ToolName::Ffmpeg],
        "9.1",
        format!("{base}/ffmpeg.zip"),
        "0".repeat(64),
        ArchiveKind::Zip,
    )];
    let (_config, provisioner) = fixture.provisioner(manifest, true).await;

    provisioner.retry();
    let status = wait_until(&provisioner, |status| {
        tool(status, "ffmpeg").state == "failed"
    })
    .await;
    let ffmpeg = tool(&status, "ffmpeg");
    assert_eq!(ffmpeg.source, None);
    assert_eq!(ffmpeg.path, None);
    let error = ffmpeg.error.as_deref().unwrap();
    assert!(error.contains("ffmpeg"), "{error}");
    assert!(error.contains("checksum mismatch"), "{error}");
    assert_eq!(hits[0].load(Ordering::SeqCst), 1);
    assert!(!fixture.tools_dir().join(binary).exists());
    assert!(names_in(&fixture.tools_dir()).is_empty());
    assert!(!fixture.root.join("evil").exists());
}

#[tokio::test]
async fn auto_off_makes_start_boot_skip_but_retry_still_downloads() {
    let fixture = Fixture::new().await;
    let binary = ToolName::Ffmpeg.binary_name();
    let archive = zip_bytes(&archive_entries(binary, b"fake-ffmpeg"));
    let sha = sha256_hex(&archive);
    let (base, hits) = serve(vec![("/ffmpeg.zip", archive, None)]).await;
    let manifest = vec![pinned(
        &[ToolName::Ffmpeg],
        "9.1",
        format!("{base}/ffmpeg.zip"),
        sha,
        ArchiveKind::Zip,
    )];
    let (_config, provisioner) = fixture.provisioner(manifest, false).await;

    provisioner.start_boot();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(hits[0].load(Ordering::SeqCst), 0);
    let status = provisioner.status();
    assert!(!status.auto_provision);
    assert_eq!(tool(&status, "ffmpeg").state, "missing");
    assert!(!fixture.tools_dir().join(binary).exists());

    provisioner.retry();
    let status = wait_until(&provisioner, |status| {
        tool(status, "ffmpeg").state == "ready"
    })
    .await;
    assert!(!status.auto_provision);
    assert_eq!(hits[0].load(Ordering::SeqCst), 1);
    assert_eq!(
        std::fs::read(fixture.tools_dir().join(binary)).unwrap(),
        b"fake-ffmpeg"
    );
}

#[tokio::test]
async fn one_archive_provisions_both_ffmpeg_and_ffprobe() {
    let fixture = Fixture::new().await;
    let ffmpeg = ToolName::Ffmpeg.binary_name();
    let ffprobe = ToolName::Ffprobe.binary_name();
    let archive = zip_bytes(&[
        ("bundle/README.txt".to_owned(), b"notes".to_vec()),
        ("../evil".to_owned(), b"escape".to_vec()),
        (format!("bundle/bin/{ffmpeg}"), b"ffmpeg-bytes".to_vec()),
        (format!("bundle/bin/{ffprobe}"), b"ffprobe-bytes".to_vec()),
    ]);
    let sha = sha256_hex(&archive);
    let (base, hits) = serve(vec![("/ffmpeg-bundle.zip", archive, None)]).await;
    let manifest = vec![pinned(
        &[ToolName::Ffmpeg, ToolName::Ffprobe],
        "9.0.2",
        format!("{base}/ffmpeg-bundle.zip"),
        sha,
        ArchiveKind::Zip,
    )];
    let (_config, provisioner) = fixture.provisioner(manifest, true).await;

    provisioner.start_boot();
    let status = wait_until(&provisioner, |status| {
        tool(status, "ffmpeg").state == "ready" && tool(status, "ffprobe").state == "ready"
    })
    .await;
    assert_eq!(tool(&status, "ffmpeg").version.as_deref(), Some("9.0.2"));
    assert_eq!(tool(&status, "ffprobe").version.as_deref(), Some("9.0.2"));
    assert_eq!(
        tool(&status, "ffmpeg").source.as_deref(),
        Some("provisioned")
    );
    assert_eq!(
        tool(&status, "ffprobe").source.as_deref(),
        Some("provisioned")
    );
    assert_eq!(hits[0].load(Ordering::SeqCst), 1);
    assert_eq!(
        std::fs::read(fixture.tools_dir().join(ffmpeg)).unwrap(),
        b"ffmpeg-bytes"
    );
    assert_eq!(
        std::fs::read(fixture.tools_dir().join(ffprobe)).unwrap(),
        b"ffprobe-bytes"
    );
    let mut expected = vec![ffmpeg.to_owned(), ffprobe.to_owned()];
    expected.sort();
    wait_for_dir(&fixture.tools_dir(), &expected).await;
}

#[tokio::test]
async fn tar_gz_provisioning_and_tools_without_an_artifact_are_unsupported() {
    let fixture = Fixture::new().await;
    let binary = ToolName::Fpcalc.binary_name();
    let archive = tar_gz_bytes(&archive_entries(binary, b"fpcalc-binary"));
    let sha = sha256_hex(&archive);
    let (base, hits) = serve(vec![("/fpcalc.tar.gz", archive, None)]).await;
    let manifest = vec![pinned(
        &[ToolName::Fpcalc],
        "1.6.2",
        format!("{base}/fpcalc.tar.gz"),
        sha,
        ArchiveKind::TarGz,
    )];
    let (_config, provisioner) = fixture.provisioner(manifest, true).await;

    let status = provisioner.status();
    assert_eq!(tool(&status, "ffmpeg").state, "unsupported");
    assert_eq!(tool(&status, "ffmpeg").version, None);
    assert_eq!(tool(&status, "ffprobe").state, "unsupported");
    assert_eq!(tool(&status, "fpcalc").state, "missing");

    provisioner.retry();
    let status = wait_until(&provisioner, |status| {
        tool(status, "fpcalc").state == "ready"
    })
    .await;
    assert_eq!(tool(&status, "fpcalc").version.as_deref(), Some("1.6.2"));
    assert_eq!(
        tool(&status, "fpcalc").source.as_deref(),
        Some("provisioned")
    );
    assert_eq!(hits[0].load(Ordering::SeqCst), 1);
    assert_eq!(
        std::fs::read(fixture.tools_dir().join(binary)).unwrap(),
        b"fpcalc-binary"
    );
    assert!(!fixture.root.join("evil").exists());
}

#[tokio::test]
async fn retry_while_a_run_is_in_flight_downloads_once() {
    let fixture = Fixture::new().await;
    let binary = ToolName::Ffmpeg.binary_name();
    let archive = zip_bytes(&archive_entries(binary, b"slow-ffmpeg"));
    let sha = sha256_hex(&archive);
    let (base, hits) = serve(vec![(
        "/ffmpeg.zip",
        archive,
        Some(Duration::from_millis(300)),
    )])
    .await;
    let manifest = vec![pinned(
        &[ToolName::Ffmpeg],
        "9.1",
        format!("{base}/ffmpeg.zip"),
        sha,
        ArchiveKind::Zip,
    )];
    let (_config, provisioner) = fixture.provisioner(manifest, true).await;

    let first = provisioner.retry();
    assert_eq!(tool(&first, "ffmpeg").state, "downloading");
    let second = provisioner.retry();
    assert_eq!(tool(&second, "ffmpeg").state, "downloading");
    provisioner.start_boot();

    let status = wait_until(&provisioner, |status| {
        tool(status, "ffmpeg").state == "ready"
    })
    .await;
    assert_eq!(
        tool(&status, "ffmpeg").source.as_deref(),
        Some("provisioned")
    );
    assert_eq!(hits[0].load(Ordering::SeqCst), 1);

    // Once ready, another retry has nothing to do.
    let status = provisioner.retry();
    assert_eq!(tool(&status, "ffmpeg").state, "ready");
    assert_eq!(hits[0].load(Ordering::SeqCst), 1);
    wait_for_dir(&fixture.tools_dir(), &[binary.to_owned()]).await;
}

#[tokio::test]
async fn status_reports_setting_and_path_sources() {
    let fixture = Fixture::new().await;
    let configured = fixture.root.join("custom-ffmpeg");
    make_executable(&configured, b"#!/bin/sh\n");
    make_executable(
        &fixture.bin_dir.join(ToolName::Ffprobe.binary_name()),
        b"#!/bin/sh\n",
    );
    let data = fixture.data_dir.to_string_lossy().into_owned();
    let bin = fixture.bin_dir.to_string_lossy().into_owned();
    let stored_configured = to_stored(&configured);
    let config = load_config(
        &fixture.db,
        &[
            ("MYDIA_DATA_DIR", data.as_str()),
            ("PATH", bin.as_str()),
            ("FFMPEG_PATH", stored_configured.as_str()),
        ],
    )
    .await;
    let manifest: Arc<[PinnedArtifact]> = Arc::from(Vec::new());
    let provisioner = ToolsProvisioner::with_manifest(config, manifest, EventBus::new(4));

    let status = provisioner.status();
    let ffmpeg = tool(&status, "ffmpeg");
    assert_eq!(ffmpeg.state, "ready");
    assert_eq!(ffmpeg.source.as_deref(), Some("setting"));
    assert_eq!(ffmpeg.path.as_deref(), Some(stored_configured.as_str()));
    let ffprobe = tool(&status, "ffprobe");
    assert_eq!(ffprobe.state, "ready");
    assert_eq!(ffprobe.source.as_deref(), Some("path"));
    assert_found_at(
        ffprobe.path.as_deref(),
        &fixture.bin_dir.join(ToolName::Ffprobe.binary_name()),
    );
    let fpcalc = tool(&status, "fpcalc");
    assert_eq!(fpcalc.state, "unsupported");
    assert_eq!(fpcalc.source, None);
}

#[tokio::test]
async fn lookup_from_config_reads_tool_settings_and_data_root() {
    let fixture = Fixture::new().await;
    let data = fixture.data_dir.to_string_lossy().into_owned();
    let stored = "C:/tools/ffmpeg.exe";
    let config = load_config(
        &fixture.db,
        &[
            ("MYDIA_DATA_DIR", data.as_str()),
            ("FFMPEG_PATH", stored),
            ("FPCALC_PATH", ""),
        ],
    )
    .await;
    let lookup = lookup_from_config(&config.current());
    assert_eq!(lookup.tools_dir, fixture.tools_dir());
    assert_eq!(lookup.ffmpeg, Some(mydia_core::paths::to_native(stored)));
    assert_eq!(lookup.ffprobe, None);
    assert_eq!(lookup.fpcalc, None);
}

#[derive(Clone)]
struct StubAuth;

fn principal(role: Role) -> Principal {
    Principal::new(
        Uuid::nil(),
        role,
        Restrictions::default(),
        None,
        AuthMethod::Bearer,
    )
}

#[async_trait::async_trait]
impl Authenticator for StubAuth {
    async fn authenticate(
        &self,
        credentials: &Credentials,
    ) -> Result<Option<Principal>, AuthFailure> {
        match credentials.bearer.as_deref() {
            Some("admin-token") => Ok(Some(principal(Role::Admin))),
            Some("user-token") => Ok(Some(principal(Role::User))),
            Some(_) => Err(AuthFailure::InvalidToken),
            None => Ok(None),
        }
    }

    async fn calendar_feed(
        &self,
        _token: &str,
        _ip: IpAddr,
    ) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        _token: &str,
        _permission: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, _user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }
}

fn tools_app(test_db: &TestDb, config: ConfigHandle) -> Router {
    let clock = Arc::new(FixedClock::new(
        DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
    ));
    let manifest: Arc<[PinnedArtifact]> = Arc::from(Vec::new());
    let events = EventBus::new(4);
    let provisioner = ToolsProvisioner::with_manifest(config.clone(), manifest, events.clone());
    let mut services = ServicesBuilder::default();
    services
        .insert::<dyn Authenticator>(Arc::new(StubAuth))
        .unwrap();
    services.insert(Arc::new(provisioner)).unwrap();
    let state = AppState {
        db: test_db.db().clone(),
        events,
        config,
        clock,
        services: services.build(),
        settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
    };
    let features: Vec<Arc<dyn mydia_http::Feature>> = vec![Arc::new(SystemFeature)];
    api_router(state, &features)
}

async fn call_json(
    router: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let res = router
        .clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

#[tokio::test]
async fn tools_routes_require_admin_and_return_the_status_shape() {
    for backend in backends() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let bin_dir = dir.path().join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let data = data_dir.to_string_lossy().into_owned();
        let bin = bin_dir.to_string_lossy().into_owned();
        let test_db = TestDb::migrated(backend).await;
        let config = load_config(
            &test_db,
            &[("MYDIA_DATA_DIR", data.as_str()), ("PATH", bin.as_str())],
        )
        .await;
        let router = tools_app(&test_db, config);

        for (method, path) in [
            ("GET", "/api/v1/system/tools"),
            ("POST", "/api/v1/system/tools/retry"),
        ] {
            let (status, _) = call_json(&router, method, path, None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
            let (status, _) = call_json(&router, method, path, Some("user-token")).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        }

        let (status, body) =
            call_json(&router, "GET", "/api/v1/system/tools", Some("admin-token")).await;
        assert_eq!(status, StatusCode::OK, "{backend:?}: {body}");
        assert_eq!(body["auto_provision"], true);
        assert_eq!(body["tools_dir"], to_stored(&data_dir.join("tools")));
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 3);
        let names: Vec<&str> = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["ffmpeg", "ffprobe", "fpcalc"]);
        for entry in tools {
            assert_eq!(entry["state"], "unsupported", "{entry}");
            assert!(entry["source"].is_null());
            assert!(entry["path"].is_null());
            assert!(entry["error"].is_null());
            assert!(entry["version"].is_null());
        }

        let (status, body) = call_json(
            &router,
            "POST",
            "/api/v1/system/tools/retry",
            Some("admin-token"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{backend:?}: {body}");
        assert_eq!(body["auto_provision"], true);
        assert_eq!(body["tools"].as_array().unwrap().len(), 3);
        assert_eq!(body["tools"][0]["name"], "ffmpeg");

        // Retry still works with automatic provisioning off.
        let config = load_config(
            &test_db,
            &[
                ("MYDIA_DATA_DIR", data.as_str()),
                ("PATH", bin.as_str()),
                ("MYDIA_TOOLS_AUTO_PROVISION", "false"),
            ],
        )
        .await;
        let router = tools_app(&test_db, config);
        let (status, body) =
            call_json(&router, "GET", "/api/v1/system/tools", Some("admin-token")).await;
        assert_eq!(status, StatusCode::OK, "{backend:?}: {body}");
        assert_eq!(body["auto_provision"], false);
        let (status, body) = call_json(
            &router,
            "POST",
            "/api/v1/system/tools/retry",
            Some("admin-token"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{backend:?}: {body}");
        assert_eq!(body["auto_provision"], false);
    }
}
