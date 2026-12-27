//! Device profiles, the compatibility decision and streaming candidates:
//! pure cases over `PlayableFile` fixtures (no ffmpeg), then the REST route
//! and the GraphQL field over a database, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_graphql::{EmptyMutation, EmptySubscription, Request, Schema};
use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request as HttpRequest, StatusCode};
use base64::Engine as _;
use chrono::Utc;
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::EventBus;
use mydia_graphql::{GqlCtx, PeerConnection, Source, errors, sdl};
use mydia_http::auth::{AuthFailure, Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory};
use mydia_library::{FileRef, Library, PlayableFile, StreamInfo, StreamKind};
use mydia_media::synth::{Synth, require_ffmpeg, video};
use mydia_streaming::StreamingFeature;
use mydia_streaming::candidates::{self, Candidate, Strategy};
use mydia_streaming::compat::{self, Decision};
use mydia_streaming::graphql::StreamingQuery;
use mydia_streaming::hls::manager::HlsManager;
use mydia_streaming::profile::DeviceProfile;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const TS: &str = "2026-08-18T21:01:36Z";

// ---------------------------------------------------------------- fixtures

fn file(container: &str, video: &str, audio: Option<&str>) -> PlayableFile {
    PlayableFile {
        id: Uuid::new_v4(),
        media_item_id: None,
        episode_id: None,
        local_path: None,
        relative_path: Some(format!("film.{container}")),
        library_root: None,
        size: None,
        container: Some(container.to_owned()),
        format_name: None,
        resolution: Some("1080p".to_owned()),
        video_codec: Some(video.to_owned()),
        audio_codec: audio.map(str::to_owned),
        width: Some(1920),
        height: Some(1080),
        bitrate: Some(5_000_000),
        duration: Some(596.5),
        hdr_format: None,
        dolby_vision_profile: None,
        dolby_vision_bl_compat_id: None,
        streams: None,
        mtime: None,
    }
}

fn header(value: &Value) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
}

fn profile(value: &Value) -> DeviceProfile {
    DeviceProfile::parse(Some(&header(value)))
}

fn summary(list: &[Candidate]) -> Vec<(Strategy, &str)> {
    list.iter()
        .map(|c| (c.strategy, c.container.as_str()))
        .collect()
}

fn browser(f: &PlayableFile) -> Vec<Candidate> {
    candidates::for_profile(f, &DeviceProfile::browser_default(), false)
}

// -------------------------------------------------------------- pure cases

#[test]
fn h264_aac_mp4_direct_play_then_transcode() {
    let f = file("mp4", "H.264 (High)", Some("AAC"));
    assert_eq!(
        compat::decide(&f, &DeviceProfile::browser_default(), false),
        Decision::DirectPlay
    );
    let list = browser(&f);
    assert_eq!(
        list,
        vec![
            Candidate {
                strategy: Strategy::DirectPlay,
                mime: r#"video/mp4; codecs="avc1.640028, mp4a.40.2""#.to_owned(),
                container: "mp4".to_owned(),
                video_codec: Some("avc1.640028".to_owned()),
                audio_codec: Some("mp4a.40.2".to_owned()),
            },
            Candidate {
                strategy: Strategy::Transcode,
                mime: r#"video/mp2t; codecs="avc1.640028, mp4a.40.2""#.to_owned(),
                container: "ts".to_owned(),
                video_codec: Some("avc1.640028".to_owned()),
                audio_codec: Some("mp4a.40.2".to_owned()),
            },
        ]
    );
}

#[test]
fn mkv_h264_remux_list() {
    let f = file("mkv", "H.264 (Main)", Some("AAC"));
    assert_eq!(
        compat::decide(&f, &DeviceProfile::browser_default(), false),
        Decision::NeedsRemux
    );
    let list = browser(&f);
    assert_eq!(
        summary(&list),
        [
            (Strategy::Remux, "mp4"),
            (Strategy::HlsCopy, "ts"),
            (Strategy::Transcode, "ts")
        ]
    );
    // The remux advertises the container it produces, with the source codecs.
    assert_eq!(
        list[0].mime,
        r#"video/mp4; codecs="avc1.4d0028, mp4a.40.2""#
    );
    assert_eq!(
        list[1].mime,
        r#"video/mp2t; codecs="avc1.4d0028, mp4a.40.2""#
    );
    assert_eq!(list[2].video_codec.as_deref(), Some("avc1.640028"));
    // The remuxable list is a server capability: a flv is remuxed too, an
    // ogg is not.
    assert_eq!(
        compat::decide(
            &file("flv", "H.264", None),
            &DeviceProfile::browser_default(),
            false
        ),
        Decision::NeedsRemux
    );
    assert_eq!(
        compat::decide(
            &file("ogg", "H.264", None),
            &DeviceProfile::browser_default(),
            false
        ),
        Decision::NeedsTranscoding
    );
}

#[test]
fn hevc_without_profile_support_hls_copy_variants_then_transcode() {
    let f = file("mkv", "HEVC (Main 10)", Some("AAC"));
    assert_eq!(
        compat::decide(&f, &DeviceProfile::browser_default(), false),
        Decision::NeedsTranscoding
    );
    let list = browser(&f);
    assert_eq!(list.len(), 7);
    assert!(
        list[..6]
            .iter()
            .all(|c| c.strategy == Strategy::HlsCopy && c.container == "ts")
    );
    let video: Vec<_> = list[..6]
        .iter()
        .map(|c| c.video_codec.as_deref().unwrap())
        .collect();
    assert_eq!(
        video,
        [
            "hvc1.2.4.L120.B0",
            "hev1.2.4.L120.B0",
            "hvc1.1.6.L93.B0",
            "hev1.1.6.L93.B0",
            "hvc1",
            "hev1"
        ]
    );
    assert_eq!(
        list[0].mime,
        r#"video/mp2t; codecs="hvc1.2.4.L120.B0, mp4a.40.2""#
    );
    assert_eq!(list[6].strategy, Strategy::Transcode);
    // A codec with no RFC 6381 string has nothing to copy: transcode only.
    let mpeg2 = browser(&file("mkv", "MPEG-2", Some("AC3")));
    assert_eq!(summary(&mpeg2), [(Strategy::Transcode, "ts")]);
}

fn stream(kind: StreamKind, bit_depth: Option<i64>, profile: Option<&str>) -> StreamInfo {
    StreamInfo {
        kind: Some(kind),
        bit_depth,
        profile: profile.map(str::to_owned),
        ..StreamInfo::default()
    }
}

#[test]
fn claimed_codec_failing_conditions_drops_hls_copy() {
    let mut f = file("mp4", "HEVC (Main 10)", Some("AAC"));
    f.streams = Some(vec![
        stream(StreamKind::Video, Some(10), Some("Main 10")),
        stream(StreamKind::Audio, None, None),
    ]);
    let claims = |conditions: Value| {
        profile(&json!({
            "containers": ["mp4"], "videoCodecs": ["hevc"], "audioCodecs": ["aac"],
            "hdrFormats": ["hdr10"],
            "codecProfiles": [{"type": "video", "codec": "hevc", "conditions": conditions}],
        }))
    };
    // The tablet that opens HEVC Main but not Main 10.
    let main_only = claims(json!([
        {"property": "videoBitDepth", "condition": "lessThanEqual", "value": "8"}]));
    assert_eq!(
        compat::decide(&f, &main_only, false),
        Decision::NeedsTranscoding
    );
    assert_eq!(
        summary(&candidates::for_profile(&f, &main_only, false)),
        [(Strategy::Transcode, "ts")]
    );
    // Without the condition the same claim direct-plays.
    let any = claims(json!([]));
    assert_eq!(compat::decide(&f, &any, false), Decision::DirectPlay);
    let list = candidates::for_profile(&f, &any, false);
    assert_eq!(list[0].strategy, Strategy::DirectPlay);
    assert_eq!(list[0].video_codec.as_deref(), Some("hvc1.2.4.L120.B0"));
}

#[test]
fn hdr_rejected_by_profile_needs_transcoding_when_tonemap_available() {
    let mut f = file("mp4", "H.264 (High)", Some("AAC"));
    f.hdr_format = Some("hdr10_plus".to_owned());
    let hlg_only = profile(&json!({
        "containers": ["mp4"], "videoCodecs": ["h.264"], "audioCodecs": ["aac"],
        "hdrFormats": ["hlg"],
    }));
    // The server cannot tonemap: HDR is never transcoded on the client's behalf.
    assert_eq!(compat::decide(&f, &hlg_only, false), Decision::DirectPlay);
    // It can, and the client lists no token of this file: transcode, and no
    // stream-copy candidate, which would hand back the untonemapped picture.
    assert_eq!(
        compat::decide(&f, &hlg_only, true),
        Decision::NeedsTranscoding
    );
    assert_eq!(
        summary(&candidates::for_profile(&f, &hlg_only, true)),
        [(Strategy::Transcode, "ts")]
    );
    // HDR10+ also offers `hdr10`, so a client listing that keeps direct play.
    let hdr10 = profile(&json!({
        "containers": ["mp4"], "videoCodecs": ["h.264"], "audioCodecs": ["aac"],
        "hdrFormats": ["hdr10"],
    }));
    assert_eq!(compat::decide(&f, &hdr10, true), Decision::DirectPlay);
    // The legacy spelling is mapped, and so is the browser default (all tokens).
    let legacy = profile(&json!({
        "containers": ["mp4"], "videoCodecs": ["h.264"], "audioCodecs": ["aac"],
        "hdrFormats": ["hdr10plus"],
    }));
    assert_eq!(compat::decide(&f, &legacy, true), Decision::DirectPlay);
    assert_eq!(
        compat::decide(&f, &DeviceProfile::browser_default(), true),
        Decision::DirectPlay
    );
    // Remux does not hide HDR either: a remuxable file is transcoded first.
    f.container = Some("mkv".to_owned());
    assert_eq!(
        compat::decide(&f, &hlg_only, true),
        Decision::NeedsTranscoding
    );
    // Dolby Vision profile 5 has no base layer: only libplacebo can tonemap it.
    let mut dv5 = file("mp4", "H.264 (High)", Some("AAC"));
    dv5.dolby_vision_profile = Some(5);
    assert!(
        !compat::Tonemap {
            zscale: true,
            ..compat::Tonemap::NONE
        }
        .can_tonemap(&compat::Hdr::of(&dv5))
    );
    assert!(
        compat::Tonemap {
            libplacebo: true,
            ..compat::Tonemap::NONE
        }
        .can_tonemap(&compat::Hdr::of(&dv5))
    );
}

#[test]
fn malformed_profile_header_uses_browser_default() {
    let hevc = file("mp4", "HEVC (Main)", Some("AAC"));
    let default = DeviceProfile::browser_default();
    // A well-formed header claiming HEVC direct-plays it...
    let claims =
        header(&json!({"containers": ["mp4"], "videoCodecs": ["hevc"], "audioCodecs": ["aac"]}));
    assert_eq!(
        compat::decide(&hevc, &DeviceProfile::parse(Some(&claims)), false),
        Decision::DirectPlay
    );
    // ...and every malformed one answers as the browser default does.
    let bad_condition = header(&json!({
        "containers": ["mp4"], "videoCodecs": ["hevc"], "audioCodecs": ["aac"],
        "codecProfiles": [{"type": "video", "codec": "hevc",
            "conditions": [{"property": "bogus", "condition": "equals", "value": "1"}]}],
    }));
    for bad in [
        "not-base64!".to_owned(),
        header(&json!("a string")),
        header(&json!({"videoCodecs": ["hevc", ""]})),
        bad_condition,
        format!("{claims}{}", "A".repeat(4096)),
    ] {
        assert_eq!(DeviceProfile::parse(Some(&bad)), default, "{bad}");
        assert_eq!(
            compat::decide(&hevc, &DeviceProfile::parse(Some(&bad)), false),
            Decision::NeedsTranscoding
        );
    }
    assert_eq!(DeviceProfile::parse(None), default);
}

#[test]
fn mime_codec_strings_match_elixir() {
    // (container, video codec, audio codec) -> the DIRECT_PLAY or REMUX
    // candidate's (container, video, audio, mime) from `Candidates` at
    // 870a9ecb0.
    let table = [
        (
            "mp4",
            "H.264 (High)",
            "AAC",
            "mp4",
            "avc1.640028",
            "mp4a.40.2",
            "video/mp4",
        ),
        (
            "mp4",
            "H.264 (Main)",
            "MP3",
            "mp4",
            "avc1.4d0028",
            "mp4a.40.34",
            "video/mp4",
        ),
        (
            "webm",
            "VP9",
            "Opus",
            "webm",
            "vp09.00.31.08",
            "opus",
            "video/webm",
        ),
        (
            "webm",
            "AV1",
            "Vorbis",
            "webm",
            "av01.0.09M.08",
            "vorbis",
            "video/webm",
        ),
        (
            "m4v",
            "H.264 (Baseline)",
            "AAC",
            "m4v",
            "avc1.420028",
            "mp4a.40.2",
            "video/mp4",
        ),
        (
            "mkv",
            "H.264 (High 10)",
            "HE-AAC",
            "mp4",
            "avc1.6e0028",
            "mp4a.40.5",
            "video/mp4",
        ),
        (
            "avi",
            "H.264 (High)",
            "AAC",
            "mp4",
            "avc1.640028",
            "mp4a.40.2",
            "video/mp4",
        ),
    ];
    for (container, video, audio, out_container, v, a, mime) in table {
        let first = &browser(&file(container, video, Some(audio)))[0];
        assert_eq!(
            (
                first.container.as_str(),
                first.video_codec.as_deref(),
                first.audio_codec.as_deref()
            ),
            (out_container, Some(v), Some(a)),
            "{container} {video}"
        );
        assert_eq!(
            first.mime,
            format!("{mime}; codecs=\"{v}, {a}\""),
            "{container} {video}"
        );
    }
    // No audio track: the codecs parameter has the video alone.
    let silent = &browser(&file("mp4", "H.264 (High)", None))[0];
    assert_eq!(silent.mime, r#"video/mp4; codecs="avc1.640028""#);
    assert_eq!(silent.audio_codec, None);
    // A DIRECT_PLAY candidate keeps the stored container, which has its own
    // MIME mapping: `mov` is not direct-playable by the browser default, but
    // an unmapped one falls back to video/mp4.
    let mut custom = file("mp4", "H.264 (High)", Some("AAC"));
    let tv =
        profile(&json!({"containers": ["mov"], "videoCodecs": ["h.264"], "audioCodecs": ["aac"]}));
    custom.container = Some("mov".to_owned());
    let first = &candidates::for_profile(&custom, &tv, false)[0];
    assert_eq!(
        (first.strategy, first.container.as_str()),
        (Strategy::DirectPlay, "mov")
    );
    assert!(first.mime.starts_with("video/mp4; codecs="));
}

#[test]
fn container_falls_back_to_the_extension_then_unknown() {
    let mut f = file("mkv", "H.264 (High)", Some("AAC"));
    f.container = None;
    f.relative_path = Some("Some Film (2019).MKV".to_owned());
    assert_eq!(compat::container_format(&f), "mkv");
    assert_eq!(
        compat::decide(&f, &DeviceProfile::browser_default(), false),
        Decision::NeedsRemux
    );
    f.relative_path = Some("no-extension".to_owned());
    assert_eq!(compat::container_format(&f), "");
    f.relative_path = None;
    assert_eq!(compat::container_format(&f), "unknown");
    assert_eq!(
        compat::decide(&f, &DeviceProfile::browser_default(), false),
        Decision::NeedsTranscoding
    );
    // `get_container_format/1` takes the first comma-separated format_name
    // alias before the extension; a stored container wins over both.
    assert_eq!(
        compat::container_format_from(None, Some("mov,mp4,m4a,3gp,3g2,mj2"), Some("video.mov")),
        "mov"
    );
    assert_eq!(
        compat::container_format_from(None, Some(" mp4 "), Some("video.mkv")),
        "mp4"
    );
    assert_eq!(
        compat::container_format_from(Some("mkv"), Some("mp4"), Some("video.mp4")),
        "mkv"
    );
    assert_eq!(
        compat::container_format_from(None, None, Some("video.MKV")),
        "mkv"
    );
    assert_eq!(compat::container_format_from(None, None, None), "unknown");
}

#[test]
fn remux_audio_follows_the_device_profile() {
    let audio = |index: i64, codec: Option<&str>| StreamInfo {
        index: Some(index),
        kind: Some(StreamKind::Audio),
        codec: codec.map(str::to_owned),
        channels: Some(6),
        ..StreamInfo::default()
    };
    let mut f = file("mkv", "H.264 (High)", Some("EAC3"));
    f.streams = Some(vec![
        StreamInfo {
            index: Some(0),
            kind: Some(StreamKind::Video),
            codec: Some("h264".to_owned()),
            ..StreamInfo::default()
        },
        audio(1, Some("EAC3")),
        audio(2, Some("AC3")),
        audio(3, Some("FLAC")),
        audio(4, Some("DTS")),
        audio(5, None),
    ]);
    let browser = DeviceProfile::browser_default();
    // The browser default accepts AAC, MP3, Opus and Vorbis only: EAC3, AC3,
    // FLAC and DTS are encoded, and a mapped stream with no codec too.
    for index in [1, 2, 3, 4, 5] {
        assert!(compat::remux_audio_needs_encode(&f, Some(index), &browser));
    }
    // No mapped stream emits no `-map` and copies ffmpeg's implicit choice.
    assert!(!compat::remux_audio_needs_encode(&f, None, &browser));
    // A profile that declares EAC3, AC3 and FLAC gets them copied (channels
    // preserved); DTS stays an encode.
    let surround = profile(&json!({
        "containers": ["mkv"], "videoCodecs": ["h.264"],
        "audioCodecs": ["eac3", "ac3", "flac"],
    }));
    for index in [1, 2, 3] {
        assert!(
            !compat::remux_audio_needs_encode(&f, Some(index), &surround),
            "{index}"
        );
    }
    assert!(compat::remux_audio_needs_encode(&f, Some(4), &surround));
    assert!(compat::remux_audio_needs_encode(&f, Some(5), &surround));
    // An AAC stream is copied even under the browser default.
    f.streams = Some(vec![audio(1, Some("AAC"))]);
    assert!(!compat::remux_audio_needs_encode(&f, Some(1), &browser));
}

#[test]
fn metadata_has_the_elixir_fields() {
    let mut f = file("mkv", "HEVC (Main 10)", Some("AAC"));
    f.hdr_format = Some("hdr10".to_owned());
    f.dolby_vision_profile = Some(8);
    f.dolby_vision_bl_compat_id = Some(1);
    let m = candidates::metadata(&f, vec!["eng".to_owned()]);
    assert_eq!(
        serde_json::to_value(&m).unwrap(),
        json!({
            "duration": 596.5, "width": 1920, "height": 1080, "bitrate": 5_000_000,
            "resolution": "1080p", "hdr_format": "Dolby Vision",
            "dolby_vision_profile": 8, "dolby_vision_bl_compat_id": 1,
            "original_codec": "HEVC (Main 10)", "original_audio_codec": "AAC",
            "container": "mkv", "preferred_audio_languages": ["eng"],
        })
    );
}

// ----------------------------------------------------------- over a database

#[derive(Default)]
struct Fake(Mutex<HashMap<Uuid, Principal>>);

#[async_trait]
impl Authenticator for Fake {
    async fn authenticate(&self, c: &Credentials) -> Result<Option<Principal>, AuthFailure> {
        let Some(cookie) = c.session.as_deref() else {
            return Ok(None);
        };
        let id = Uuid::parse_str(cookie).map_err(|_| AuthFailure::InvalidToken)?;
        self.0
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .map(Some)
            .ok_or(AuthFailure::InvalidToken)
    }

    async fn calendar_feed(&self, _t: &str, _ip: IpAddr) -> Result<Option<Principal>, AuthFailure> {
        Ok(None)
    }

    async fn media_token(
        &self,
        _t: &str,
        _p: MediaPermission,
    ) -> Result<Principal, MediaAuthFailure> {
        Err(MediaAuthFailure::Invalid)
    }

    async fn stream_link(&self, user_id: Uuid) -> Result<Option<Principal>, AuthFailure> {
        Ok(self.0.lock().unwrap().get(&user_id).cloned())
    }
}

struct Roots(String);

#[async_trait]
impl LibraryPathDirectory for Roots {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(vec![])
    }

    async fn get(&self, _id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(None)
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids.iter().map(|id| (*id, self.0.clone())).collect())
    }
}

struct Env {
    db: TestDb,
    state: AppState,
    router: Router,
    fake: Arc<Fake>,
    library: Uuid,
    dir: tempfile::TempDir,
}

/// What a file row stores about its codecs.
struct Codecs<'a> {
    video: &'a str,
    audio: &'a str,
    metadata: Value,
    hdr: Option<&'a str>,
}

impl Env {
    async fn new(backend: Backend) -> Env {
        let db = TestDb::migrated(backend).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(Utc::now()));
        let events = EventBus::new(16);
        let dir = tempfile::tempdir().unwrap();
        let (library, fake) = (Uuid::new_v4(), Arc::new(Fake::default()));
        let mut services = ServicesBuilder::default();
        services.insert::<dyn Authenticator>(fake.clone()).unwrap();
        services
            .insert::<dyn LibraryPathDirectory>(Arc::new(Roots(
                dir.path().to_str().unwrap().to_owned(),
            )))
            .unwrap();
        StreamingFeature
            .provide(
                &ProvideCtx {
                    db: db.db().clone(),
                    events: events.clone(),
                    clock: clock.clone(),
                    config: config.clone(),
                },
                &mut services,
            )
            .unwrap();
        let state = AppState {
            db: db.db().clone(),
            events,
            config,
            clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        let router = Router::new()
            .merge(StreamingFeature.legacy_routes())
            .with_state(state.clone());
        let env = Env {
            db,
            state,
            router,
            fake,
            library,
            dir,
        };
        env.sql(&[format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{library}', '{}', 'mixed', '{TS}', '{TS}')",
            env.dir.path().display()
        )])
        .await;
        env
    }

    async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    async fn user(&self, restrictions: Restrictions) -> Principal {
        let p = Principal::new(
            Uuid::new_v4(),
            Role::User,
            restrictions,
            None,
            AuthMethod::Session,
        );
        self.sql(&[format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) VALUES ('{}', 'user', '{TS}', '{TS}')",
            p.user_id
        )])
        .await;
        self.fake.0.lock().unwrap().insert(p.user_id, p.clone());
        p
    }

    /// A stored per-item audio language choice for `user`.
    async fn audio_pref(&self, user: &Principal, item: Uuid, language: &str) {
        self.sql(&[format!(
            "INSERT INTO audio_language_preferences (id, user_id, media_item_id, language, \
             inserted_at, updated_at) VALUES ('{}', '{}', '{item}', '{language}', '{TS}', '{TS}')",
            Uuid::new_v4(),
            user.user_id
        )])
        .await;
    }

    /// A movie with one file; returns (movie, file).
    async fn movie(&self, category: &str, codecs: &Codecs<'_>) -> (Uuid, Uuid) {
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let relative = format!("{file}.mkv");
        std::fs::write(self.dir.path().join(&relative), b"0123456789").unwrap();
        let hdr = codecs
            .hdr
            .map_or_else(|| "NULL".to_owned(), |h| format!("'{h}'"));
        self.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', '{category}', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 resolution, bitrate, codec, audio_codec, hdr_format, metadata, inserted_at, \
                 updated_at) VALUES ('{file}', '{movie}', '{}', '{relative}', '1080p', 5000000, \
                 '{}', '{}', {hdr}, '{}', '{TS}', '{TS}')",
                self.library, codecs.video, codecs.audio, codecs.metadata
            ),
        ])
        .await;
        (movie, file)
    }

    async fn get(
        &self,
        uri: &str,
        who: Option<&Principal>,
        profile: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut req = HttpRequest::builder().method(Method::GET).uri(uri);
        if let Some(p) = who {
            req = req.header("cookie", format!("mydia_session={}", p.user_id));
        }
        if let Some(profile) = profile {
            req = req.header("x-mydia-device-profile", profile);
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    /// A stream route's status, `x-streaming-mode` and JSON body (if any).
    async fn stream(
        &self,
        uri: &str,
        who: &Principal,
        profile: Option<&str>,
    ) -> (StatusCode, Option<String>, Value) {
        let mut req = HttpRequest::builder()
            .method(Method::GET)
            .uri(uri)
            .header("cookie", format!("mydia_session={}", who.user_id));
        if let Some(profile) = profile {
            req = req.header("x-mydia-device-profile", profile);
        }
        let res = self
            .router
            .clone()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = res.status();
        let mode = res
            .headers()
            .get("x-streaming-mode")
            .map(|v| v.to_str().unwrap().to_owned());
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            mode,
            serde_json::from_slice(&body).unwrap_or(Value::Null),
        )
    }

    async fn gql(
        &self,
        who: Option<&Principal>,
        source: Source,
        profile: Option<String>,
        query: &str,
    ) -> Value {
        #[derive(async_graphql::MergedObject, Default)]
        #[graphql(name = "RootQueryType")]
        struct Query(StreamingQuery);
        let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription)
            .disable_suggestions()
            .finish();
        let ctx = GqlCtx::new(self.state.clone(), who.cloned(), source, profile);
        let mut resp = schema.execute(Request::new(query).data(ctx)).await;
        errors::absinthe_compat(&mut resp);
        errors::to_json(&resp)
    }
}

fn hevc_main10() -> Codecs<'static> {
    Codecs {
        video: "HEVC (Main 10)",
        audio: "AAC",
        metadata: json!({"container": "mkv", "duration": 596.5, "width": 1920, "height": 1080}),
        hdr: Some("hdr10"),
    }
}

fn h264_mkv() -> Codecs<'static> {
    Codecs {
        video: "H.264 (High)",
        audio: "AAC",
        metadata: json!({"container": "mkv", "duration": 12.0, "width": 1280, "height": 720}),
        hdr: None,
    }
}

#[tokio::test]
async fn rest_candidates_have_the_elixir_shape() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let (movie, file) = env.movie("movie", &h264_mkv()).await;
        env.audio_pref(&ann, movie, "fra").await;
        for (kind, id) in [("movie", movie), ("file", file)] {
            let (status, body) = env
                .get(
                    &format!("/api/v1/stream/{kind}/{id}/candidates"),
                    Some(&ann),
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{kind}");
            assert_eq!(
                body["candidates"],
                json!([
                    {"strategy": "REMUX", "mime": "video/mp4; codecs=\"avc1.640028, mp4a.40.2\"",
                     "container": "mp4", "video_codec": "avc1.640028", "audio_codec": "mp4a.40.2"},
                    {"strategy": "HLS_COPY", "mime": "video/mp2t; codecs=\"avc1.640028, mp4a.40.2\"",
                     "container": "ts", "video_codec": "avc1.640028", "audio_codec": "mp4a.40.2"},
                    {"strategy": "TRANSCODE", "mime": "video/mp2t; codecs=\"avc1.640028, mp4a.40.2\"",
                     "container": "ts", "video_codec": "avc1.640028", "audio_codec": "mp4a.40.2"},
                ]),
                "{kind}"
            );
            assert_eq!(
                body["metadata"],
                json!({
                    "duration": 12.0, "width": 1280, "height": 720, "bitrate": 5_000_000,
                    "resolution": "1080p", "hdr_format": null, "dolby_vision_profile": null,
                    "dolby_vision_bl_compat_id": null, "original_codec": "H.264 (High)",
                    "original_audio_codec": "AAC", "container": "mkv",
                    "preferred_audio_languages": ["fr", "fra", "fre"],
                }),
                "{kind}"
            );
        }
        // A profile claiming mkv direct-plays the same file.
        let mkv = header(
            &json!({"containers": ["mkv"], "videoCodecs": ["h.264"], "audioCodecs": ["aac"]}),
        );
        let (_, body) = env
            .get(
                &format!("/api/v1/stream/movie/{movie}/candidates"),
                Some(&ann),
                Some(&mkv),
            )
            .await;
        assert_eq!(body["candidates"][0]["strategy"], "DIRECT_PLAY");
        assert_eq!(body["candidates"][0]["container"], "mkv");
        assert_eq!(
            body["candidates"][0]["mime"],
            "video/x-matroska; codecs=\"avc1.640028, mp4a.40.2\""
        );
        // A malformed header is the browser default.
        let (_, body) = env
            .get(
                &format!("/api/v1/stream/movie/{movie}/candidates"),
                Some(&ann),
                Some("%%%"),
            )
            .await;
        assert_eq!(body["candidates"][0]["strategy"], "REMUX");
    }
}

/// Elixir resolves `file` over `MediaFile.versions/0`, as it does a movie's.
#[tokio::test]
async fn an_extra_has_no_candidates() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let (_, extra) = env.movie("movie", &h264_mkv()).await;
        env.sql(&[format!(
            "UPDATE media_files SET extra_kind = 'featurette' WHERE id = '{extra}'"
        )])
        .await;
        let (status, body) = env
            .get(
                &format!("/api/v1/stream/file/{extra}/candidates"),
                Some(&ann),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
}

#[tokio::test]
async fn rest_candidates_errors() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let (movie, _) = env.movie("movie", &h264_mkv()).await;
        let (status, body) = env
            .get(
                &format!("/api/v1/stream/clip/{movie}/candidates"),
                Some(&ann),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            json!({"error": "Invalid content type. Use 'movie', 'episode', or 'file'"})
        );
        let missing = Uuid::new_v4();
        for (uri, text) in [
            (
                format!("/api/v1/stream/movie/{missing}/candidates"),
                "movie not found",
            ),
            (
                "/api/v1/stream/episode/nope/candidates".to_owned(),
                "episode not found",
            ),
            (
                format!("/api/v1/stream/file/{missing}/candidates"),
                "file not found",
            ),
        ] {
            let (status, body) = env.get(&uri, Some(&ann), None).await;
            assert_eq!(
                (status, body),
                (StatusCode::NOT_FOUND, json!({"error": text})),
                "{uri}"
            );
        }
        // A movie without a version file.
        let bare = Uuid::new_v4();
        env.sql(&[format!(
            "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
             VALUES ('{bare}', 'movie', 'Bare', 'movie', '{TS}', '{TS}')"
        )])
        .await;
        let (status, body) = env
            .get(
                &format!("/api/v1/stream/movie/{bare}/candidates"),
                Some(&ann),
                None,
            )
            .await;
        assert_eq!(
            (status, body),
            (
                StatusCode::NOT_FOUND,
                json!({"error": "No media files available"})
            )
        );
        // Without a stored choice the operator's list applies (`original,en`,
        // no original language known), expanded; hidden is not found.
        let (status, body) = env
            .get(
                &format!("/api/v1/stream/movie/{movie}/candidates"),
                Some(&ann),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["metadata"]["preferred_audio_languages"],
            json!(["en", "eng"])
        );
        let kid = env
            .user(Restrictions::new(Some(vec!["anime".to_owned()]), None))
            .await;
        let (status, body) = env
            .get(
                &format!("/api/v1/stream/movie/{movie}/candidates"),
                Some(&kid),
                None,
            )
            .await;
        assert_eq!(
            (status, body),
            (StatusCode::NOT_FOUND, json!({"error": "movie not found"}))
        );
        let (status, _) = env
            .get(
                &format!("/api/v1/stream/movie/{movie}/candidates"),
                None,
                None,
            )
            .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
}

#[tokio::test]
async fn candidates_probe_a_never_analyzed_file() {
    let Some(_) = require_ffmpeg() else {
        return;
    };
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let (movie, file) = (Uuid::new_v4(), Uuid::new_v4());
        let folder = env.dir.path().join(file.to_string());
        std::fs::create_dir_all(&folder).unwrap();
        video(&folder, "film", &Synth::default());
        env.sql(&[
            format!(
                "INSERT INTO media_items (id, type, title, category, inserted_at, updated_at) \
                 VALUES ('{movie}', 'movie', 'Film', 'movie', '{TS}', '{TS}')"
            ),
            format!(
                "INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, \
                 metadata, inserted_at, updated_at) VALUES ('{file}', '{movie}', '{}', \
                 '{file}/film.mkv', '{{}}', '{TS}', '{TS}')",
                env.library
            ),
        ])
        .await;
        let (status, body) = env
            .get(
                &format!("/api/v1/stream/movie/{movie}/candidates"),
                Some(&ann),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{backend:?}");
        assert_eq!(body["metadata"]["original_codec"], json!("h264"));
        assert_eq!(body["metadata"]["container"], json!("mkv"));
        assert_eq!(body["candidates"][0]["strategy"], json!("REMUX"));
        let probed = Library::from_state(&env.state)
            .playable_file(&ann, FileRef::File(file))
            .await
            .unwrap();
        assert_eq!(probed.container.as_deref(), Some("mkv"));
        assert_eq!(probed.video_codec.as_deref(), Some("h264"));
    }
}

#[tokio::test]
async fn stream_without_strategy_auto_detects_with_the_profile() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let mp4 = Codecs {
            metadata: json!({"container": "mp4"}),
            ..h264_mkv()
        };
        let (_, direct) = env.movie("movie", &mp4).await;
        let (_, mkv) = env.movie("movie", &h264_mkv()).await;
        let (_, hevc) = env.movie("movie", &hevc_main10()).await;
        let mkv_ok = header(
            &json!({"containers": ["mkv"], "videoCodecs": ["h.264"], "audioCodecs": ["aac"]}),
        );
        let uri = |id: Uuid, query: &str| format!("/api/v1/stream/file/{id}{query}");
        let cases: [(String, Option<&str>, StatusCode, &str); 8] = [
            (uri(direct, ""), None, StatusCode::OK, "direct"),
            (uri(mkv, ""), None, StatusCode::OK, "remux"),
            // Transcoding redirects to an HLS session.
            (uri(hevc, ""), None, StatusCode::FOUND, "transcode"),
            // A profile that opens mkv direct-plays it.
            (uri(mkv, ""), Some(&mkv_ok), StatusCode::OK, "direct"),
            // A malformed one is the browser default.
            (uri(mkv, ""), Some("%%%"), StatusCode::OK, "remux"),
            // An unknown strategy auto-detects too.
            (uri(mkv, "?strategy=BOGUS"), None, StatusCode::OK, "remux"),
            (
                uri(direct, "?strategy=BOGUS"),
                None,
                StatusCode::OK,
                "direct",
            ),
            // An explicit strategy never consults the profile.
            (
                uri(mkv, "?strategy=DIRECT_PLAY"),
                None,
                StatusCode::OK,
                "direct",
            ),
        ];
        for (uri, profile, status, what) in cases {
            let (got, mode, body) = env.stream(&uri, &ann, profile).await;
            assert_eq!(got, status, "{uri}");
            if status == StatusCode::OK {
                assert_eq!(mode.as_deref(), Some(what), "{uri}");
            } else if status == StatusCode::FOUND {
                assert_eq!(mode, None, "{uri}");
            } else {
                let error = body["error"].as_str().unwrap();
                assert!(error.contains(what), "{uri}: {error}");
            }
        }
        env.state
            .services
            .get::<HlsManager>()
            .unwrap()
            .stop_all()
            .await;
    }
}

#[tokio::test]
async fn relay_peer_gets_transcode_only() {
    for backend in backends() {
        let env = Env::new(backend).await;
        let ann = env.user(Restrictions::default()).await;
        let (movie, file) = env.movie("movie", &h264_mkv()).await;
        env.audio_pref(&ann, movie, "fra").await;
        let query = format!(
            r#"{{ streamingCandidates(contentType: "movie", id: "{movie}") {{
                fileId candidates {{ strategy mime container videoCodec audioCodec }}
                metadata {{ duration width height bitrate resolution hdrFormat
                    dolbyVisionProfile dolbyVisionBlCompatId originalCodec
                    originalAudioCodec container preferredAudioLanguages }} }} }}"#
        );
        let http = Source::Http {
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let strategies = |v: &Value| -> Vec<String> {
            v["data"]["streamingCandidates"]["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["strategy"].as_str().unwrap().to_owned())
                .collect()
        };
        let all = env.gql(Some(&ann), http, None, &query).await;
        assert_eq!(strategies(&all), ["REMUX", "HLS_COPY", "TRANSCODE"]);
        assert_eq!(
            all["data"]["streamingCandidates"]["fileId"],
            file.to_string()
        );
        assert_eq!(
            all["data"]["streamingCandidates"]["metadata"],
            json!({
                "duration": 12.0, "width": 1280, "height": 720, "bitrate": 5_000_000,
                "resolution": "1080p", "hdrFormat": null, "dolbyVisionProfile": null,
                "dolbyVisionBlCompatId": null, "originalCodec": "H.264 (High)",
                "originalAudioCodec": "AAC", "container": "mkv",
                "preferredAudioLanguages": ["fr", "fra", "fre"],
            })
        );
        for (connection, want) in [
            (PeerConnection::Relay, vec!["TRANSCODE"]),
            (
                PeerConnection::Direct,
                vec!["REMUX", "HLS_COPY", "TRANSCODE"],
            ),
            (
                PeerConnection::Mixed,
                vec!["REMUX", "HLS_COPY", "TRANSCODE"],
            ),
        ] {
            let v = env
                .gql(Some(&ann), Source::P2p { connection }, None, &query)
                .await;
            assert_eq!(strategies(&v), want, "{connection:?}");
        }
        // The device profile applies to GraphQL too.
        let mkv = header(
            &json!({"containers": ["mkv"], "videoCodecs": ["h.264"], "audioCodecs": ["aac"]}),
        );
        let v = env.gql(Some(&ann), http, Some(mkv), &query).await;
        assert_eq!(strategies(&v), ["DIRECT_PLAY", "TRANSCODE"]);
        // Errors are field errors with Elixir's texts.
        let anonymous = env.gql(None, http, None, &query).await;
        assert_eq!(anonymous["errors"][0]["message"], "Authentication required");
        let bad = env
            .gql(
                Some(&ann),
                http,
                None,
                r#"{ streamingCandidates(contentType: "clip", id: "x") { fileId } }"#,
            )
            .await;
        assert_eq!(
            bad["errors"][0]["message"],
            "Invalid content type. Use 'movie', 'episode', or 'file'"
        );
        let missing = env
            .gql(
                Some(&ann),
                http,
                None,
                r#"{ streamingCandidates(contentType: "episode", id: "x") { fileId } }"#,
            )
            .await;
        assert_eq!(missing["errors"][0]["message"], "episode not found");
    }
}

#[test]
fn sdl_matches_elixir_for_streaming_candidate_types() {
    #[derive(async_graphql::MergedObject, Default)]
    #[graphql(name = "RootQueryType")]
    struct Query(StreamingQuery);
    let schema = Schema::build(Query::default(), EmptyMutation, EmptySubscription)
        .disable_suggestions()
        .finish();
    let snapshot = include_str!("../../../../parity/graphql/schema.graphql");
    let ours = sdl::canonicalize(&schema.sdl()).unwrap();
    let theirs = sdl::canonicalize(snapshot).unwrap();
    let names = [
        "streamingCandidates",
        "StreamingCandidate",
        "StreamingCandidateStrategy",
        "StreamingCandidatesResult",
        "StreamingMetadata",
    ];
    for name in names {
        assert!(
            !sdl::definitions(&ours, &[name]).is_empty(),
            "{name} is not defined"
        );
    }
    assert_eq!(
        sdl::definitions(&ours, &names),
        sdl::definitions(&theirs, &names)
    );
}
