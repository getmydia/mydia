//! Updating the server's own program from a local release server. The program
//! is a shell script that answers `--version`.
#![allow(
    clippy::unwrap_used,
    reason = "test: a setup failure must fail the test"
)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::Query;
use axum::routing::get;
use mydia_config::{ConfigHandle, LoadOptions, load};
use mydia_db::Backend;
use mydia_db::harness::TestDb;
use mydia_http::services::{Services, ServicesBuilder};
use mydia_system::hooks::{StreamingMetricsSource, StreamingSessionCounts};
use mydia_system::self_update::install::previous_path;
use mydia_system::self_update::release::{Asset, ReleaseSource};
use mydia_system::self_update::{
    Installed, Method, RestartRequest, SelfUpdater, Unsupported, UpdateError, UpdateState,
    UpdateStatus, hold_file, write_result,
};
use mydia_system::tools::ArchiveKind;
use mydia_system::update_check::{AvailableUpdate, UpdateCheckSlot};
use serde_json::json;
use sha2::{Digest as _, Sha256};

const ASSET: Asset = Asset {
    name: "mydia-server-test.tar.gz",
    kind: ArchiveKind::TarGz,
    binary: "mydia",
};

fn script(version: &str) -> String {
    format!("#!/bin/sh\necho 'mydia {version}*abcdef0'\n")
}

fn archive(program: &str) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (name, body) in [("LICENSE", "text"), ("mydia", program)] {
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o644);
        builder
            .append_data(
                &mut header,
                format!("mydia-server-test/{name}"),
                body.as_bytes(),
            )
            .unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn sha256(bytes: &[u8]) -> String {
    let mut hex = String::new();
    for byte in Sha256::digest(bytes) {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

/// Serves release 1.1.0 with `program` in its archive, listed with `checksum`
/// (by default the right one).
async fn release_server(program: &str, checksum: Option<String>) -> String {
    let archive = archive(program);
    let sums = format!(
        "{}  {}\n",
        checksum.unwrap_or_else(|| sha256(&archive)),
        ASSET.name
    );
    let releases = json!([{
        "tag_name": "v1.1.0",
        "draft": false,
        "prerelease": false,
        "assets": [{ "name": ASSET.name }, { "name": "SHA256SUMS" }],
    }]);
    let router = Router::new()
        .route(
            "/releases",
            get(move || async move { axum::Json(releases) }),
        )
        .route(
            "/download/v1.1.0/SHA256SUMS",
            get(move || async move { sums }),
        )
        .route(
            "/download/v1.1.0/mydia-server-test.tar.gz",
            get(move || async move { archive }),
        );
    serve(router).await
}

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    format!("http://127.0.0.1:{port}")
}

async fn config(env: &[(&str, &str)]) -> ConfigHandle {
    let db = TestDb::migrated(Backend::Sqlite).await;
    let opts = LoadOptions {
        config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
        env: env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect(),
    };
    ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts)
}

fn installed(dir: &Path) -> Installed {
    let program = dir.join("mydia");
    std::fs::write(&program, script("1.0.0")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    Installed {
        program,
        version: "1.0.0".to_owned(),
        asset: ASSET,
    }
}

/// Runs one update to its end.
async fn update(
    env: &[(&str, &str)],
    target: (Installed, Method),
) -> (UpdateStatus, Arc<RestartRequest>) {
    let restart = Arc::new(RestartRequest::default());
    let updater = Arc::new(SelfUpdater::with_target(
        config(env).await,
        Arc::clone(&restart),
        Ok(target),
    ));
    updater.start().unwrap();
    assert_eq!(updater.status().state, UpdateState::Installing);
    let finished = async {
        while updater.status().state == UpdateState::Installing {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), finished)
        .await
        .unwrap();
    (updater.status(), restart)
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn an_update_replaces_the_program_keeps_the_old_one_and_asks_for_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let installed = installed(dir.path());
    let program = installed.program.clone();
    let url = release_server(&script("1.1.0"), None).await;

    let (status, restart) =
        update(&[("MYDIA_UPDATE_URL", &url)], (installed, Method::Direct)).await;

    assert_eq!(status.state, UpdateState::Restarting, "{:?}", status.error);
    assert!(restart.is_requested());
    assert_eq!(std::fs::read_to_string(&program).unwrap(), script("1.1.0"));
    let mode = std::fs::metadata(&program).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o755);
    assert_eq!(
        std::fs::read_to_string(previous_path(&program)).unwrap(),
        script("1.0.0")
    );
    assert_eq!(
        files_in(dir.path()),
        [".mydia-update", "mydia", "mydia.previous"]
    );
}

/// A damaged download, a program that does not run and one that is not the
/// promised version all leave the working program alone.
#[tokio::test]
async fn a_bad_release_changes_nothing() {
    for (program, checksum, expected) in [
        (script("1.1.0"), Some("0".repeat(64)), "checksum mismatch"),
        ("#!/bin/sh\nexit 3\n".to_owned(), None, "does not run"),
        (script("1.0.9"), None, "instead of version 1.1.0"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let installed = installed(dir.path());
        let path = installed.program.clone();
        let url = release_server(&program, checksum).await;

        let (status, restart) =
            update(&[("MYDIA_UPDATE_URL", &url)], (installed, Method::Direct)).await;

        assert_eq!(status.state, UpdateState::Failed);
        let error = status.error.unwrap();
        assert!(error.contains(expected), "{error}");
        assert!(!restart.is_requested());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), script("1.0.0"));
        assert_eq!(files_in(dir.path()), [".mydia-update", "mydia"]);
    }
}

/// The Linux system service only touches the request file and reads what the
/// root helper reports.
#[tokio::test]
async fn the_helper_is_asked_and_its_answer_shown() {
    for (answer, state) in [
        (Ok("1.1.0".to_owned()), UpdateState::Restarting),
        (Err(UpdateError::UpToDate), UpdateState::Failed),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let request = dir.path().join("request");
        let result = dir.path().join("result");
        // An earlier update's answer is not mistaken for this one's.
        write_result(&result, &Ok("1.0.0".to_owned())).unwrap();
        let method = Method::Helper {
            request: request.clone(),
            result: result.clone(),
        };
        let error = answer.as_ref().err().map(ToString::to_string);
        tokio::spawn(async move {
            while !request.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            write_result(&result, &answer).unwrap();
        });

        let (status, restart) = update(&[], (installed(dir.path()), method)).await;

        assert_eq!(status.state, state);
        assert_eq!(status.error, error);
        // The helper restarts the service.
        assert!(!restart.is_requested());
    }
}

/// The helper's answer changes to an error when the restart fails.
#[tokio::test]
async fn a_service_that_does_not_restart_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let request = dir.path().join("request");
    let result = dir.path().join("result");
    let method = Method::Helper {
        request: request.clone(),
        result: result.clone(),
    };
    let updater = Arc::new(SelfUpdater::with_target(
        config(&[]).await,
        Arc::default(),
        Ok((installed(dir.path()), method)),
    ));
    updater.start().unwrap();
    while !request.exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    write_result(&result, &Ok("1.1.0".to_owned())).unwrap();
    wait_for(&updater, UpdateState::Restarting).await;
    write_result(&result, &Err(UpdateError::NotRestarted)).unwrap();
    wait_for(&updater, UpdateState::Failed).await;
    assert!(updater.status().error.unwrap().contains("did not restart"));
}

async fn wait_for(updater: &SelfUpdater, state: UpdateState) {
    let reached = async {
        while updater.status().state != state {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), reached)
        .await
        .unwrap();
}

/// Someone who starts watching during the download puts an unattended update
/// off, and only that one.
#[tokio::test]
async fn an_unattended_update_waits_for_viewers_and_a_requested_one_does_not() {
    let url = release_server(&script("1.1.0"), None).await;
    for (unattended, state, version) in [
        (true, UpdateState::Idle, "1.0.0"),
        (false, UpdateState::Restarting, "1.1.0"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let installed = installed(dir.path());
        let program = installed.program.clone();
        let updater = Arc::new(SelfUpdater::with_target(
            config(&[("MYDIA_UPDATE_URL", &url)]).await,
            Arc::default(),
            Ok((installed, Method::Direct)),
        ));
        if unattended {
            updater.start_unattended(&services("1.1.0", 1)).unwrap();
        } else {
            updater.start().unwrap();
        }
        wait_for(&updater, state).await;
        assert_eq!(std::fs::read_to_string(program).unwrap(), script(version));
    }
}

/// The root helper learns from a file that someone is watching.
#[tokio::test]
async fn the_helper_is_told_to_wait_for_viewers() {
    let dir = tempfile::tempdir().unwrap();
    let request = dir.path().join("request");
    let result = dir.path().join("result");
    let hold = hold_file(&request);
    let updater = Arc::new(SelfUpdater::with_target(
        config(&[]).await,
        Arc::default(),
        Ok((
            installed(dir.path()),
            Method::Helper {
                request: request.clone(),
                result: result.clone(),
            },
        )),
    ));
    updater.start_unattended(&services("1.1.0", 1)).unwrap();
    while !request.exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(hold.exists());
    write_result(&result, &Err(UpdateError::Playing)).unwrap();
    wait_for(&updater, UpdateState::Idle).await;
    assert!(!hold.exists());
}

/// After `mydia update` replaced the program of a running server, that server's
/// own update must not replace it again and lose the previous one.
#[tokio::test]
async fn a_program_that_is_already_new_is_not_replaced_again() {
    let dir = tempfile::tempdir().unwrap();
    let installed = installed(dir.path());
    let program = installed.program.clone();
    std::fs::write(&program, script("1.2.0")).unwrap();
    std::fs::write(previous_path(&program), script("1.0.0")).unwrap();
    let url = release_server(&script("1.1.0"), None).await;

    let (status, _) = update(&[("MYDIA_UPDATE_URL", &url)], (installed, Method::Direct)).await;

    assert_eq!(status.state, UpdateState::Restarting, "{:?}", status.error);
    assert_eq!(std::fs::read_to_string(&program).unwrap(), script("1.2.0"));
    assert_eq!(
        std::fs::read_to_string(previous_path(&program)).unwrap(),
        script("1.0.0")
    );
}

/// That server's restart waits for viewers as an installation does.
#[tokio::test]
async fn a_program_that_is_already_new_waits_for_viewers_too() {
    let dir = tempfile::tempdir().unwrap();
    let installed = installed(dir.path());
    let program = installed.program.clone();
    std::fs::write(&program, script("1.2.0")).unwrap();
    let url = release_server(&script("1.1.0"), None).await;
    let updater = Arc::new(SelfUpdater::with_target(
        config(&[("MYDIA_UPDATE_URL", &url)]).await,
        Arc::default(),
        Ok((installed, Method::Direct)),
    ));

    updater.start_unattended(&services("1.1.0", 1)).unwrap();

    wait_for(&updater, UpdateState::Idle).await;
    assert_eq!(std::fs::read_to_string(&program).unwrap(), script("1.2.0"));
}

/// A page full of releases that do not fit leads to the next one.
#[tokio::test]
async fn releases_past_the_first_page_are_found() {
    let router = Router::new().route(
        "/releases",
        get(|Query(query): Query<HashMap<String, String>>| async move {
            let release = |tag: String, prerelease: bool| {
                json!({
                    "tag_name": tag,
                    "draft": false,
                    "prerelease": prerelease,
                    "assets": [{ "name": ASSET.name }],
                })
            };
            axum::Json(if query["page"] == "1" {
                (0..50)
                    .map(|n| release(format!("v2.0.0-beta.{n}"), true))
                    .collect()
            } else {
                vec![release("v1.1.0".to_owned(), false)]
            })
        }),
    );
    let source = ReleaseSource::at(&serve(router).await);
    let dir = tempfile::tempdir().unwrap();
    let net = mydia_net::Client::new(&config(&[]).await.current());
    let newest = installed(dir.path()).newest(&net, &source).await.unwrap();
    assert_eq!(newest.as_deref(), Some("1.1.0"));
}

struct Streams(u64);

#[async_trait::async_trait]
impl StreamingMetricsSource for Streams {
    async fn session_counts(&self) -> StreamingSessionCounts {
        StreamingSessionCounts {
            direct: self.0,
            ..StreamingSessionCounts::default()
        }
    }
}

fn services(newest: &str, streams: u64) -> Services {
    let slot = UpdateCheckSlot::default();
    slot.set(Some(AvailableUpdate {
        version: newest.to_owned(),
        url: None,
    }));
    let mut services = ServicesBuilder::default();
    services.insert(Arc::new(slot)).unwrap();
    services
        .insert::<dyn StreamingMetricsSource>(Arc::new(Streams(streams)))
        .unwrap();
    services.build()
}

#[tokio::test]
async fn unattended_updates_need_the_setting_a_newer_release_and_no_viewers() {
    let dir = tempfile::tempdir().unwrap();
    let on: &[(&str, &str)] = &[("UPDATE_AUTO_INSTALL", "true")];
    for (env, newest, streams, due) in [
        (on, "1.1.0", 0, true),
        (&[][..], "1.1.0", 0, false),
        (on, "1.0.0", 0, false),
        (on, "1.1.0", 1, false),
    ] {
        let updater = SelfUpdater::with_target(
            config(env).await,
            Arc::default(),
            Ok((installed(dir.path()), Method::Direct)),
        );
        assert_eq!(
            updater.is_due(&services(newest, streams)).await,
            due,
            "{env:?} {newest} {streams}"
        );
    }
}

/// Also in a build that has a version, as the release workflow's tests are, so
/// nothing here can reach GitHub.
#[tokio::test]
async fn a_server_with_updates_switched_off_refuses_to_update() {
    let env = [("MYDIA_SELF_UPDATE", "false")];
    let updater = Arc::new(SelfUpdater::new(config(&env).await, Arc::default()));
    assert_eq!(updater.status().unsupported, Some(Unsupported::Managed));
    assert!(matches!(
        updater.start(),
        Err(UpdateError::Unsupported(Unsupported::Managed))
    ));
}
