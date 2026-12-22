//! Media tokens (`Mydia.RemoteAccess.MediaToken`) and device-scoped access
//! tokens: the Elixir fixtures, the claims Rust issues, and the
//! authenticator's `MediaAuth` checks against a fake `DeviceDirectory`, on
//! every backend.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use base64::Engine as _;
use chrono::{DateTime, TimeDelta, Utc};
use mydia_accounts::crypto::jwt::{Issuer, JwtError};
use mydia_accounts::entities::users;
use mydia_accounts::hooks::{DeviceDirectory, DeviceStatus};
use mydia_accounts::media_token::{ALL_PERMISSIONS, MEDIA_ACCESS};
use mydia_accounts::{Accounts, AccountsFeature};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, MediaPermission, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_http::auth::{Authenticator, Credentials};
use mydia_http::media_auth::MediaAuthFailure;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use sea_orm::ActiveModelTrait as _;
use sea_orm::ActiveValue::Set;
use serde_json::{Map, Value, json};
use uuid::Uuid;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/auth.json")).unwrap()
}

fn fx(key: &str) -> String {
    fixture()[key].as_str().unwrap().to_owned()
}

fn fx_uuid(key: &str) -> Uuid {
    Uuid::parse_str(&fx(key)).unwrap()
}

fn at(ts: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(ts, 0).unwrap()
}

/// One minute after the fixture media tokens were issued.
fn default_now() -> DateTime<Utc> {
    at(fixture()["media_token_claims"]["iat"].as_i64().unwrap() + 60)
}

fn payload(token: &str) -> Map<String, Value> {
    let part = token.split('.').nth(1).unwrap();
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(part)
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

/// The `remote_devices` the tests know: owner and whether active.
#[derive(Default)]
struct FakeDevices {
    enabled: AtomicBool,
    broken: AtomicBool,
    active: Mutex<HashMap<Uuid, (Uuid, bool)>>,
    touched: Mutex<Vec<Uuid>>,
}

impl FakeDevices {
    fn with(device: Uuid, active: bool) -> Self {
        let devices = Self::default();
        devices.enabled.store(true, Ordering::SeqCst);
        devices
            .active
            .lock()
            .unwrap()
            .insert(device, (fx_uuid("user_id"), active));
        devices
    }

    fn touched(&self) -> Vec<Uuid> {
        self.touched.lock().unwrap().clone()
    }
}

#[async_trait]
impl DeviceDirectory for FakeDevices {
    async fn login_device(
        &self,
        _user_id: Uuid,
        _client_device_id: Option<&str>,
        _name: Option<&str>,
        _platform: Option<&str>,
    ) -> Result<Uuid, String> {
        Err("not used".to_owned())
    }

    async fn device_active(&self, device_id: Uuid) -> Result<bool, String> {
        if self.broken.load(Ordering::SeqCst) {
            return Err("database is down".to_owned());
        }
        Ok(self
            .active
            .lock()
            .unwrap()
            .get(&device_id)
            .is_some_and(|(_, active)| *active))
    }

    async fn device_status(&self, device_id: Uuid, user_id: Uuid) -> Result<DeviceStatus, String> {
        if self.broken.load(Ordering::SeqCst) {
            return Err("database is down".to_owned());
        }
        Ok(match self.active.lock().unwrap().get(&device_id) {
            Some((owner, true)) if *owner == user_id => DeviceStatus::Active,
            Some((owner, false)) if *owner == user_id => DeviceStatus::Revoked,
            _ => DeviceStatus::NotFound,
        })
    }

    async fn verify_device_token(&self, _token: &str) -> Result<Option<(Uuid, Uuid)>, String> {
        Ok(None)
    }

    async fn touch(&self, device_id: Uuid) {
        self.touched.lock().unwrap().push(device_id);
    }

    fn remote_access_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }
}

struct App {
    state: AppState,
    devices: Option<Arc<FakeDevices>>,
    _db: TestDb,
}

impl App {
    /// `AccountsFeature` provided and started, with `devices` registered as
    /// the `DeviceDirectory` hook when given.
    async fn new(backend: Backend, devices: Option<FakeDevices>) -> App {
        let test_db = TestDb::migrated(backend).await;
        let env = HashMap::from([
            ("GUARDIAN_SECRET_KEY".to_owned(), fx("jwt_secret")),
            ("SECRET_KEY_BASE".to_owned(), fx("secret_key_base")),
        ]);
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(16),
            clock: Arc::new(FixedClock::new(default_now())),
            config,
        };
        let feature = AccountsFeature;
        let mut services = ServicesBuilder::default();
        feature.provide(&ctx, &mut services).unwrap();
        let devices = devices.map(Arc::new);
        if let Some(devices) = &devices {
            services
                .insert::<dyn DeviceDirectory>(devices.clone())
                .unwrap();
        }
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::new(feature.settings()).unwrap()),
        };
        feature.start(&state);
        App {
            state,
            devices,
            _db: test_db,
        }
    }

    fn auth(&self) -> Arc<dyn Authenticator> {
        self.state.services.get::<dyn Authenticator>().unwrap()
    }

    fn accounts(&self) -> Arc<Accounts> {
        self.state.services.get::<Accounts>().unwrap()
    }

    fn devices(&self) -> &FakeDevices {
        self.devices.as_deref().unwrap()
    }

    /// The fixture user (`user_id`), a restricted readonly account.
    async fn insert_fixture_user(&self) -> Uuid {
        let id = fx_uuid("user_id");
        let then = UtcSeconds::new(at(1_600_000_000));
        users::ActiveModel {
            id: Set(DbUuid(id)),
            username: Set(Some("elixir".to_owned())),
            email: Set(Some("elixir@example.com".to_owned())),
            password_hash: Set(None),
            oidc_sub: Set(None),
            oidc_issuer: Set(None),
            role: Set("readonly".to_owned()),
            display_name: Set(None),
            avatar_url: Set(None),
            last_login_at: Set(None),
            inserted_at: Set(then),
            updated_at: Set(then),
            username_source: Set(None),
            totp_secret_encrypted: Set(None),
            totp_enabled_at: Set(None),
            totp_last_used_at: Set(None),
        }
        .insert(self.state.db.conn())
        .await
        .unwrap();
        self.accounts()
            .set_restrictions(id, vec!["movie".to_owned()], Some(12))
            .await
            .unwrap();
        id
    }

    async fn media(&self, token: &str, perm: MediaPermission) -> Result<Role, MediaAuthFailure> {
        self.auth().media_token(token, perm).await.map(|p| p.role)
    }
}

#[test]
fn verifies_elixir_media_token() {
    let f = fixture();
    let issuer = Issuer::new(fx("jwt_secret").as_bytes());
    let now = default_now();

    let claims = issuer
        .verify_typed(&fx("media_token"), MEDIA_ACCESS, now)
        .unwrap();
    assert_eq!(claims.sub, fx("device_id"));
    assert_eq!(claims.user_id.as_deref(), Some(fx("user_id").as_str()));
    assert_eq!(
        claims.permissions,
        Some(vec![
            "stream".to_owned(),
            "download".to_owned(),
            "thumbnails".to_owned()
        ])
    );
    assert_eq!(claims.exp, f["media_token_claims"]["exp"].as_i64().unwrap());

    let stream = issuer
        .verify_typed(&fx("media_token_stream"), MEDIA_ACCESS, now)
        .unwrap();
    assert_eq!(stream.permissions, Some(vec!["stream".to_owned()]));

    assert_eq!(
        issuer
            .verify_typed(&fx("media_token_expired"), MEDIA_ACCESS, now)
            .unwrap_err(),
        JwtError::Expired
    );
    // Neither kind of token passes for the other.
    assert_eq!(
        issuer.verify(&fx("media_token"), now).unwrap_err(),
        JwtError::Invalid
    );
    assert_eq!(
        issuer
            .verify_typed(&fx("token"), MEDIA_ACCESS, now)
            .unwrap_err(),
        JwtError::Invalid
    );
}

#[tokio::test]
async fn rust_media_token_has_elixir_claims() {
    let app = App::new(Backend::Sqlite, None).await;
    let (device, user) = (fx_uuid("device_id"), fx_uuid("user_id"));
    let (token, expires) = app
        .accounts()
        .issue_media_token(device, user, &ALL_PERMISSIONS);
    let claims = payload(&token);
    let iat = claims["iat"].as_i64().unwrap();
    assert_eq!(iat, default_now().timestamp());
    assert_eq!(claims["typ"], "media_access");
    assert_eq!(claims["sub"], device.to_string());
    assert_eq!(claims["user_id"], user.to_string());
    assert_eq!(
        claims["permissions"],
        json!(["stream", "download", "thumbnails"])
    );
    assert_eq!(claims["exp"].as_i64().unwrap() - iat, 86_400);
    assert_eq!(claims["nbf"].as_i64().unwrap(), iat - 1);
    assert_eq!(
        (&claims["iss"], &claims["aud"]),
        (&json!("mydia"), &json!("mydia"))
    );
    assert_eq!(expires, default_now() + TimeDelta::hours(24));
    // The same key set as Elixir's token.
    let mut ours: Vec<&String> = claims.keys().collect();
    let elixir = fixture()["media_token_claims"].as_object().unwrap().clone();
    let mut theirs: Vec<&String> = elixir.keys().collect();
    ours.sort();
    theirs.sort();
    assert_eq!(ours, theirs);

    let (stream, _) = app.accounts().issue_media_token(device, user, &["stream"]);
    assert_eq!(payload(&stream)["permissions"], json!(["stream"]));
}

#[tokio::test]
async fn rust_access_token_carries_the_device() {
    let app = App::new(Backend::Sqlite, None).await;
    let (device, user) = (fx_uuid("device_id"), fx_uuid("user_id"));
    let (token, expires) = app.accounts().issue_access_token(user, Some(device));
    let claims = payload(&token);
    assert_eq!(claims["typ"], "access");
    assert_eq!(claims["sub"], user.to_string());
    assert_eq!(claims["device_id"], device.to_string());
    assert_eq!(expires, default_now() + TimeDelta::days(30));

    let (plain, _) = app.accounts().issue_access_token(user, None);
    assert!(!payload(&plain).contains_key("device_id"));
}

#[tokio::test]
async fn access_token_device_id_sets_the_principal_device() {
    for backend in backends() {
        let app = App::new(backend, None).await;
        let user = app.insert_fixture_user().await;
        let creds = |bearer: String| Credentials {
            session: None,
            bearer: Some(bearer),
            api_key: None,
            ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
        };
        let p = app
            .auth()
            .authenticate(&creds(fx("token")))
            .await
            .unwrap()
            .unwrap();
        assert_eq!((p.user_id, p.method), (user, AuthMethod::Bearer));
        assert_eq!(p.device_id, Some(fx_uuid("device_id")));

        let (plain, _) = app.accounts().issue_access_token(user, None);
        let p = app
            .auth()
            .authenticate(&creds(plain))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(p.device_id, None);
        // A media token is not an access token.
        assert!(
            app.auth()
                .authenticate(&creds(fx("media_token")))
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn elixir_media_token_authenticates_its_device() {
    for backend in backends() {
        let device = fx_uuid("device_id");
        let app = App::new(backend, Some(FakeDevices::with(device, true))).await;
        let user = app.insert_fixture_user().await;

        let p = app
            .auth()
            .media_token(&fx("media_token"), MediaPermission::Stream)
            .await
            .unwrap();
        assert_eq!(p.user_id, user);
        assert_eq!(p.method, AuthMethod::MediaToken);
        assert_eq!(p.device_id, Some(device));
        assert_eq!(p.role, Role::Readonly);
        assert_eq!(
            p.restrictions.allowed_categories,
            Some(vec!["movie".to_owned()])
        );
        assert_eq!(p.restrictions.max_content_age, Some(12));
        assert!(p.time_zone.is_some());
        assert_eq!(app.devices().touched(), vec![device]);

        for perm in [MediaPermission::Download, MediaPermission::Thumbnails] {
            assert_eq!(
                app.media(&fx("media_token"), perm).await,
                Ok(Role::Readonly)
            );
        }
        // A stream-only token streams but does not download; a refused
        // request does not count as the device being seen.
        assert_eq!(
            app.media(&fx("media_token_stream"), MediaPermission::Stream)
                .await,
            Ok(Role::Readonly)
        );
        let seen = app.devices().touched().len();
        assert_eq!(
            app.media(&fx("media_token_stream"), MediaPermission::Download)
                .await,
            Err(MediaAuthFailure::InsufficientPermissions)
        );
        assert_eq!(app.devices().touched().len(), seen);

        // A token Rust issues works the same way.
        let (rust, _) = app
            .accounts()
            .issue_media_token(device, user, &["download"]);
        assert_eq!(
            app.media(&rust, MediaPermission::Download).await,
            Ok(Role::Readonly)
        );
        assert_eq!(
            app.media(&rust, MediaPermission::Stream).await,
            Err(MediaAuthFailure::InsufficientPermissions)
        );
    }
}

#[tokio::test]
async fn media_token_refusals_match_media_auth() {
    for backend in backends() {
        let device = fx_uuid("device_id");
        let app = App::new(backend, Some(FakeDevices::with(device, false))).await;
        let user = app.insert_fixture_user().await;
        let stream = MediaPermission::Stream;

        // Revoked: 403. Deleted (unknown) device: 401 `Invalid device`.
        assert_eq!(
            app.media(&fx("media_token"), stream).await,
            Err(MediaAuthFailure::DeviceRevoked)
        );
        let (other, _) = app
            .accounts()
            .issue_media_token(Uuid::new_v4(), user, &ALL_PERMISSIONS);
        assert_eq!(
            app.media(&other, stream).await,
            Err(MediaAuthFailure::InvalidDevice)
        );

        // A deleted user takes its devices with it (ON DELETE CASCADE), so
        // its token names no device of that user: `Invalid device` too.
        app.devices()
            .active
            .lock()
            .unwrap()
            .insert(device, (user, true));
        let (orphan, _) =
            app.accounts()
                .issue_media_token(device, Uuid::new_v4(), &ALL_PERMISSIONS);
        assert_eq!(
            app.media(&orphan, stream).await,
            Err(MediaAuthFailure::InvalidDevice)
        );
        // Even if the directory still listed the device, a missing user is
        // the same refusal.
        let ghost_user = Uuid::new_v4();
        let ghost_device = Uuid::new_v4();
        app.devices()
            .active
            .lock()
            .unwrap()
            .insert(ghost_device, (ghost_user, true));
        let (ghost, _) =
            app.accounts()
                .issue_media_token(ghost_device, ghost_user, &ALL_PERMISSIONS);
        assert_eq!(
            app.media(&ghost, stream).await,
            Err(MediaAuthFailure::InvalidDevice)
        );

        assert_eq!(
            app.media(&fx("media_token_expired"), stream).await,
            Err(MediaAuthFailure::Expired)
        );
        for bad in [
            "garbage",
            fx("token").as_str(),
            fx("expired_token").as_str(),
        ] {
            assert_eq!(app.media(bad, stream).await, Err(MediaAuthFailure::Invalid));
        }

        // A database error is a 500, never a pass or a plain refusal.
        app.devices().broken.store(true, Ordering::SeqCst);
        assert_eq!(
            app.media(&fx("media_token"), stream).await,
            Err(MediaAuthFailure::Internal)
        );
        app.devices().broken.store(false, Ordering::SeqCst);

        // Remote access off refuses before the token is read.
        app.devices().enabled.store(false, Ordering::SeqCst);
        for token in [fx("media_token"), "garbage".to_owned()] {
            assert_eq!(
                app.media(&token, stream).await,
                Err(MediaAuthFailure::RemoteAccessDisabled)
            );
        }
        assert!(app.devices().touched().is_empty());
    }
}

#[tokio::test]
async fn without_a_device_directory_media_tokens_are_refused() {
    for backend in backends() {
        let app = App::new(backend, None).await;
        app.insert_fixture_user().await;
        assert_eq!(
            app.media(&fx("media_token"), MediaPermission::Stream).await,
            Err(MediaAuthFailure::RemoteAccessDisabled)
        );
    }
}
