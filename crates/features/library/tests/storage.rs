//! `mydia_library::storage`: the local and S3 backends (against the
//! in-process [`FakeS3`]), the facade's path resolution, and the
//! `storage_backends` service with declared (YAML/env) backends.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{TimeZone as _, Utc};
use futures::StreamExt as _;
use mydia_config::{ConfigHandle, LoadOptions, load, load_with_validators};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends};
use mydia_http::Feature as _;
use mydia_library::LibraryFeature;
use mydia_library::storage::backends::{BackendError, BackendInput};
use mydia_library::storage::{self, Location, Source, Storage, StorageBackends, StorageErrorKind};
use mydia_library::test_support::FakeS3;

fn s3_location(fake: &FakeS3, prefix: &str) -> Location {
    Location::s3(
        Arc::new(fake.backend("media")),
        prefix,
        format!("s3://media/{prefix}"),
    )
}

async fn config(db: &Db, env: &[(&str, &str)], yaml: &str) -> (ConfigHandle, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yml");
    std::fs::write(&file, yaml).unwrap();
    let opts = LoadOptions {
        config_file: file,
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<HashMap<_, _>>(),
    };
    (ConfigHandle::new(load(&opts, db).await.unwrap(), opts), dir)
}

fn clock() -> Arc<FixedClock> {
    Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
    ))
}

#[tokio::test]
async fn s3_stat_range_and_presign() {
    let fake = FakeS3::start("library").await;
    fake.put("movies/Film (2020)/film.mkv", b"0123456789".to_vec());
    let loc = s3_location(&fake, "movies/");
    let source = Source::new(loc, "Film (2020)/film.mkv");
    assert_eq!(source.path, "s3://media/movies/Film (2020)/film.mkv");

    let entry = source.stat().await.unwrap();
    assert_eq!(entry.size, 10);
    assert_eq!(source.read_range(2, 5).await.unwrap(), b"23456");
    assert_eq!(source.read().await.unwrap(), b"0123456789");

    let mut stream = source.stream_range(8, 2).await.unwrap();
    let mut got = Vec::new();
    while let Some(chunk) = stream.next().await {
        got.extend_from_slice(&chunk.unwrap());
    }
    assert_eq!(got, b"89");

    // Asking for more than the object holds is a provider fault, not a
    // shorter success.
    let mut short = source.stream_range(5, 20).await.unwrap();
    let mut last = None;
    while let Some(chunk) = short.next().await {
        last = Some(chunk);
    }
    assert_eq!(last.unwrap().unwrap_err().kind, StorageErrorKind::Provider);

    let url = source.input().await.unwrap();
    assert!(
        url.starts_with(&format!(
            "{}/library/movies/Film%20%282020%29/film.mkv?",
            fake.endpoint()
        )),
        "{url}"
    );
    assert!(url.contains("X-Amz-Signature="));
    assert_eq!(
        storage::redact(&url),
        format!(
            "{}/library/movies/Film%20%282020%29/film.mkv",
            fake.endpoint()
        )
    );

    let missing = Source::new(s3_location(&fake, "movies/"), "nope.mkv");
    assert_eq!(
        missing.stat().await.unwrap_err().kind,
        StorageErrorKind::NotFound
    );
    assert_eq!(
        missing.input().await.unwrap_err().kind,
        StorageErrorKind::NotFound
    );
}

#[tokio::test]
async fn s3_writes_moves_and_deletes() {
    let fake = FakeS3::start("library").await;
    let loc = s3_location(&fake, "tv/");
    let a = Source::new(loc.clone(), "Show/a.mkv");
    a.put_binary(b"abc".to_vec(), false, false).await.unwrap();
    assert_eq!(fake.get("tv/Show/a.mkv").unwrap().as_ref(), b"abc");
    let err = a.put_binary(b"x".to_vec(), true, false).await.unwrap_err();
    assert_eq!(err.kind, StorageErrorKind::Exists);

    let b = Source::new(loc.clone(), ".mydia-trash/id/a.mkv");
    storage::rename(&a, &b).await.unwrap();
    assert_eq!(fake.keys(), vec!["tv/.mydia-trash/id/a.mkv".to_owned()]);

    // Full walks skip the trash; delimited listings show only one level.
    Source::new(loc.clone(), "Show/b.mkv")
        .put_binary(b"b".to_vec(), false, false)
        .await
        .unwrap();
    let all = loc.list().await.unwrap();
    assert_eq!(
        all.iter()
            .map(|e| e.relative_path.as_str())
            .collect::<Vec<_>>(),
        vec!["Show/b.mkv"]
    );
    assert_eq!(loc.ls("Show").await.unwrap(), vec!["b.mkv".to_owned()]);
    assert!(loc.list_dir().await.unwrap().is_empty());
    loc.validate().await.unwrap();

    // Copying to a local file and back.
    let dir = tempfile::tempdir().unwrap();
    let local = Source::local_file(&dir.path().join("x/b.mkv").display().to_string());
    storage::copy(&Source::new(loc.clone(), "Show/b.mkv"), &local)
        .await
        .unwrap();
    assert_eq!(std::fs::read(dir.path().join("x/b.mkv")).unwrap(), b"b");
    let back = Source::new(loc.clone(), "Show/c.mkv");
    storage::rename(&local, &back).await.unwrap();
    assert!(!dir.path().join("x/b.mkv").exists());
    assert_eq!(fake.get("tv/Show/c.mkv").unwrap().as_ref(), b"b");

    // Deleting is idempotent; a prefix delete never takes the location.
    b.delete().await.unwrap();
    b.delete().await.unwrap();
    assert_eq!(
        loc.delete_prefix("").await.unwrap_err().kind,
        StorageErrorKind::Misconfigured
    );
    loc.delete_prefix("Show").await.unwrap();
    assert!(fake.keys().is_empty());
}

#[tokio::test]
async fn s3_errors_map_to_kinds() {
    let fake = FakeS3::start("library").await;
    fake.put("a.mkv", b"a".to_vec());
    let source = Source::new(s3_location(&fake, ""), "a.mkv");
    fake.set_status_override(Some(403));
    assert_eq!(
        source.stat().await.unwrap_err().kind,
        StorageErrorKind::Forbidden
    );
    fake.set_status_override(Some(400));
    assert_eq!(
        source.stat().await.unwrap_err().kind,
        StorageErrorKind::Provider
    );
    fake.set_status_override(None);
    assert_eq!(source.stat().await.unwrap().size, 1);

    // A backend whose endpoint is not a plain URL never reaches a client.
    let mut bad = fake.backend("bad");
    bad.endpoint = Some("ftp://x".into());
    let source = Source::new(Location::s3(Arc::new(bad), "", "s3://bad"), "a.mkv");
    let err = source.stat().await.unwrap_err();
    assert_eq!(err.kind, StorageErrorKind::Misconfigured);
    assert_eq!(err.message, "invalid endpoint for storage backend bad");

    // Nothing listens: unreachable, never "missing".
    let endpoint = fake.endpoint().to_owned();
    let mut dead = fake.backend("dead");
    drop(fake);
    dead.endpoint = Some(endpoint);
    let source = Source::new(Location::s3(Arc::new(dead), "", "s3://dead"), "a.mkv");
    let err = Storage::test_connection(&match &source.location {
        Location::S3 { backend, .. } => (**backend).clone(),
        Location::Local { .. } => unreachable!(),
    })
    .await
    .unwrap_err();
    assert_eq!(err.kind, StorageErrorKind::Unreachable, "{err:?}");
}

#[tokio::test]
async fn local_backend_semantics() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().display().to_string();
    let loc = Location::local(root.clone());
    let a = Source::new(loc.clone(), "Movie/a.mkv");
    assert_eq!(a.stat().await.unwrap_err().kind, StorageErrorKind::NotFound);
    a.put_binary(b"hello".to_vec(), false, true).await.unwrap();
    assert_eq!(a.stat().await.unwrap().size, 5);
    assert_eq!(a.read_range(1, 3).await.unwrap(), b"ell");
    assert_eq!(a.input().await.unwrap(), format!("{root}/Movie/a.mkv"));
    assert_eq!(
        a.put_binary(b"x".to_vec(), true, false)
            .await
            .unwrap_err()
            .kind,
        StorageErrorKind::Exists
    );
    // A directory is not a file.
    let dir_source = Source::new(loc.clone(), "Movie");
    assert_eq!(
        dir_source.stat().await.unwrap_err().kind,
        StorageErrorKind::NotFound
    );

    let trash = Source::new(loc.clone(), ".mydia-trash/1/a.mkv");
    storage::rename(&a, &trash).await.unwrap();
    assert!(!a.exists().await);
    let listed = loc.list().await.unwrap();
    assert!(listed.is_empty(), "the trash is never listed: {listed:?}");
    trash.delete().await.unwrap();
    trash.delete().await.unwrap();
    assert_eq!(loc.ls("").await.unwrap().len(), 2);
}

#[tokio::test]
async fn facade_resolves_roots_and_stored_paths() {
    let fake = FakeS3::start("library").await;
    fake.put("movies/a.mkv", b"a".to_vec());
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let (config, _dir) = config(db, &[], "").await;
        let backends = StorageBackends::new(db.clone(), clock(), &config.current())
            .with_runtime(vec![fake.backend("media")]);
        let storage = Storage::from_backends(backends);

        let loc = storage.location("/srv/movies").await.unwrap();
        assert!(!loc.is_s3());
        let source = storage.source("s3://media/movies/", "a.mkv").await.unwrap();
        assert_eq!(source.path, "s3://media/movies/a.mkv");
        assert_eq!(source.stat().await.unwrap().size, 1);
        let at = storage.at("s3://media/movies/a.mkv").await.unwrap();
        assert_eq!(at.relative_path, "movies/a.mkv");
        assert!(storage.path_exists("s3://media/movies/a.mkv").await);
        assert!(!storage.path_exists("s3://media/movies/b.mkv").await);
        assert_eq!(
            storage.ls("s3://media/movies").await.unwrap(),
            vec!["a.mkv"]
        );

        let err = storage.location("s3://other/x").await.unwrap_err();
        assert_eq!(err.kind, StorageErrorKind::Misconfigured);
        assert_eq!(err.message, "unknown storage backend in s3://other/x");
        let err = storage.at("s3://media/").await.unwrap_err();
        assert_eq!(err.message, "storage path s3://media/ names no object");
        assert_eq!(
            storage.location("s3://").await.unwrap_err().message,
            "malformed storage path s3://"
        );
    }
}

fn input(name: &str) -> BackendInput {
    BackendInput {
        name: Some(name.into()),
        endpoint: Some("http://minio:9000".into()),
        region: Some("us-east-1".into()),
        bucket: Some("library".into()),
        access_key_id: Some("AK".into()),
        secret_access_key: Some("SK".into()),
        path_style: Some(true),
    }
}

fn errors(result: Result<impl std::fmt::Debug, BackendError>) -> Vec<(String, String)> {
    match result {
        Err(BackendError::Invalid(map)) => map
            .into_iter()
            .flat_map(|(k, v)| v.into_iter().map(move |m| (k.clone(), m)))
            .collect(),
        other => panic!("expected validation errors, got {other:?}"),
    }
}

#[tokio::test]
async fn backend_crud_validates_like_elixir() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let (config, _dir) = config(db, &[], "").await;
        let service = StorageBackends::new(db.clone(), clock(), &config.current());

        let e = errors(service.create(BackendInput::default(), None).await);
        assert_eq!(
            e,
            vec![
                ("access_key_id".into(), "can't be blank".into()),
                ("bucket".into(), "can't be blank".into()),
                ("name".into(), "can't be blank".into()),
                ("secret_access_key".into(), "can't be blank".into()),
            ]
        );
        let mut bad = input("-bad name");
        bad.endpoint = Some("http://user:pw@host".into());
        let e = errors(service.create(bad, None).await);
        assert_eq!(
            e,
            vec![
                ("endpoint".into(), "must be http(s)://host[:port]".into()),
                (
                    "name".into(),
                    "use letters, digits, dot, dash or underscore".into()
                ),
            ]
        );
        let e = errors(service.create(input(&"a".repeat(61)), None).await);
        assert_eq!(
            e,
            vec![("name".into(), "should be at most 60 character(s)".into())]
        );

        let created = service.create(input("media"), None).await.unwrap();
        assert_eq!(created.region, "us-east-1");
        assert!(!created.runtime);
        let e = errors(service.create(input("media"), None).await);
        assert_eq!(e, vec![("name".into(), "has already been taken".into())]);

        // A blank secret on edit keeps the stored one.
        let mut change = BackendInput {
            bucket: Some("other".into()),
            secret_access_key: Some(String::new()),
            ..BackendInput::default()
        };
        change.path_style = Some(false);
        let updated = service.update(&created.id, change, None).await.unwrap();
        assert_eq!(updated.bucket, "other");
        assert!(!updated.path_style);
        let cfg = service.config_by_name("media").await.unwrap().unwrap();
        assert_eq!(cfg.secret_access_key, "SK");

        // In use by a library path: refused with Elixir's reason.
        let roots = vec!["s3://media/movies".to_owned(), "s3://media2".to_owned()];
        match service.delete(&created.id, &roots).await {
            Err(BackendError::InUse(msg)) => assert_eq!(
                msg,
                "it is still used by 1 library path(s); remove or move them first"
            ),
            other => panic!("{other:?}"),
        }
        assert_eq!(service.delete(&created.id, &[]).await.unwrap(), "media");
        assert!(matches!(
            service.delete(&created.id, &[]).await,
            Err(BackendError::NotFound)
        ));
    }
}

#[tokio::test]
async fn declared_backends_merge_and_are_read_only() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let yaml = "storage_backends:\n  - name: yamlb\n    bucket: y\n    access_key_id: a\n    secret_access_key: s\n    path_style: \"false\"\n  - name: media\n    bucket: shadowed\n    access_key_id: a\n    secret_access_key: s\n";
        let env = [
            ("STORAGE_BACKEND_1_NAME", "envb"),
            ("STORAGE_BACKEND_1_ENDPOINT", "http://rustfs:9000"),
            ("STORAGE_BACKEND_1_BUCKET", "e"),
            ("STORAGE_BACKEND_1_ACCESS_KEY_ID", "a"),
            ("STORAGE_BACKEND_1_SECRET_ACCESS_KEY", "s"),
            ("STORAGE_BACKEND_1_REGION", "eu-west-1"),
        ];
        let (config, _dir) = config(db, &env, yaml).await;
        let service = StorageBackends::new(db.clone(), clock(), &config.current());
        service.create(input("media"), None).await.unwrap();

        let listed = service.list().await.unwrap();
        let names: Vec<(&str, bool)> = listed
            .iter()
            .map(|b| (b.name.as_str(), b.runtime))
            .collect();
        assert_eq!(
            names,
            vec![("media", false), ("yamlb", true), ("envb", true)]
        );
        assert_eq!(listed[0].bucket, "library", "the stored row wins by name");
        assert_eq!(listed[1].id, "runtime::storage_backend::yamlb");
        assert!(!listed[1].path_style);
        assert_eq!(listed[1].region, "us-east-1");
        assert_eq!(listed[2].region, "eu-west-1");

        assert!(service.exists("envb").await.unwrap());
        assert!(matches!(
            service.update(&listed[1].id, input("x"), None).await,
            Err(BackendError::ReadOnly)
        ));
        assert!(matches!(
            service.delete(&listed[2].id, &[]).await,
            Err(BackendError::ReadOnly)
        ));
        assert_eq!(
            service
                .config_by_id(&listed[2].id)
                .await
                .unwrap()
                .unwrap()
                .bucket,
            "e"
        );
    }
}

#[tokio::test]
async fn invalid_declared_backend_fails_config_load() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let db = test_db.db();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.yml");
        std::fs::write(
            &file,
            r"
storage_backends:
  - name: Good
    bucket: y
    access_key_id: a
    secret_access_key: s
  - name: bad name
    endpoint: ftp://example
    bucket: b
    access_key_id: a
    secret_access_key: s
  - name: missing
    endpoint: http://user:pass@host:9000
    path_style: notabool
",
        )
        .unwrap();
        let opts = LoadOptions {
            config_file: file.clone(),
            env: HashMap::new(),
        };
        let validators = LibraryFeature.config_validators();
        let err = load_with_validators(&opts, db, &validators)
            .await
            .unwrap_err();
        assert!(
            matches!(err, mydia_config::ConfigError::Section { .. }),
            "{backend:?}: {err}"
        );
        let message = err.to_string();
        assert!(
            message.contains("invalid configuration for section `storage_backends`"),
            "{message}"
        );
        assert!(
            message.contains("storage_backends[1].name")
                && message.contains("use letters, digits, dot, dash or underscore"),
            "{message}"
        );
        assert!(
            message.contains("storage_backends[1].endpoint")
                && message.contains("must be http(s)://host[:port]"),
            "{message}"
        );
        assert!(
            message.contains("storage_backends[2].bucket") && message.contains("can't be blank"),
            "{message}"
        );
        assert!(
            message.contains("storage_backends[2].access_key_id")
                && message.contains("can't be blank"),
            "{message}"
        );
        assert!(
            message.contains("storage_backends[2].secret_access_key")
                && message.contains("can't be blank"),
            "{message}"
        );
        assert!(
            message.contains("storage_backends[2].endpoint")
                && message.contains("must be http(s)://host[:port]"),
            "{message}"
        );
        assert!(
            message.contains("storage_backends[2].path_style"),
            "{message}"
        );
        assert!(message.contains("config.yml"), "{message}");

        // A valid declared list still loads.
        std::fs::write(
            &file,
            "storage_backends:\n  - name: Good\n    bucket: y\n    access_key_id: a\n    secret_access_key: s\n",
        )
        .unwrap();
        load_with_validators(&opts, db, &validators).await.unwrap();
    }
}

#[tokio::test]
async fn invalid_declared_backend_in_env_fails_config_load() {
    let test_db = TestDb::migrated(mydia_db::Backend::Sqlite).await;
    let db = test_db.db();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.yml");
    std::fs::write(&file, "").unwrap();
    let env = HashMap::from([
        ("STORAGE_BACKEND_1_NAME".to_owned(), "bad name".to_owned()),
        (
            "STORAGE_BACKEND_1_ENDPOINT".to_owned(),
            "localhost:9000".to_owned(),
        ),
        ("STORAGE_BACKEND_1_BUCKET".to_owned(), "b".to_owned()),
        ("STORAGE_BACKEND_1_ACCESS_KEY_ID".to_owned(), "a".to_owned()),
        (
            "STORAGE_BACKEND_1_SECRET_ACCESS_KEY".to_owned(),
            "s".to_owned(),
        ),
    ]);
    let opts = LoadOptions {
        config_file: file,
        env,
    };
    let err = load_with_validators(&opts, db, &LibraryFeature.config_validators())
        .await
        .unwrap_err();
    let message = err.to_string();
    assert!(
        message.contains("STORAGE_BACKEND_1_NAME")
            && message.contains("use letters, digits, dot, dash or underscore"),
        "{message}"
    );
    assert!(
        message.contains("STORAGE_BACKEND_1_ENDPOINT")
            && message.contains("must be http(s)://host[:port]"),
        "{message}"
    );
    assert!(message.contains("the environment"), "{message}");
}
