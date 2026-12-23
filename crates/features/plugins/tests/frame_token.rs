//! Plugin frame token credentials through the real `Authenticator` hook: the
//! token binds to the stored password hash fingerprint, so a password change
//! invalidates it and a profile change does not.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::items_after_statements,
    clippy::uninlined_format_args,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, TimeDelta, Utc};
use mydia_accounts::{Accounts, AccountsFeature, NewUser, ProfileUpdate};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::Role;
use mydia_core::clock::{Clock as _, FixedClock};
use mydia_db::harness::{TestDb, backends};
use mydia_events::EventBus;
use mydia_http::auth::Authenticator;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx, api_router};
use mydia_plugins::error::PluginError;
use mydia_plugins::frame_token;
use mydia_plugins::runtime::{
    ContractVersion, GuestCall, GuestCallResult, GuestRuntime, Handler, PageResponse,
};
use mydia_plugins::{ConfiguredPluginsFeature, PluginsService};
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

const SECRET: &str = "test-guardian-secret-key-0123456789abcdef";
const SLUG: &str = "frame-plugin";
const NO_PASSWORD_FINGERPRINT: &str = "e3b0c44298fc1c14";

struct FakeRuntime;

#[async_trait]
impl GuestRuntime for FakeRuntime {
    async fn validate_component(&self, _wasm: &[u8]) -> Result<ContractVersion, PluginError> {
        Ok(ContractVersion::V18)
    }

    async fn start_plugin(
        &self,
        _slug: &str,
        _wasm: &[u8],
    ) -> Result<ContractVersion, PluginError> {
        Ok(ContractVersion::V18)
    }

    async fn stop_plugin(&self, _slug: &str) {}

    fn running(&self, _slug: &str) -> bool {
        true
    }

    fn contract_version(&self, _slug: &str) -> Option<ContractVersion> {
        Some(ContractVersion::V18)
    }

    async fn call(&self, call: GuestCall) -> Result<GuestCallResult, PluginError> {
        if call.handler == Handler::OnHttp {
            return Ok(GuestCallResult::Page(PageResponse {
                status: 200,
                headers: Vec::new(),
                body: "page body".to_owned(),
            }));
        }
        Ok(GuestCallResult::Json(json!({})))
    }
}

struct Fixture {
    router: Router,
    state: AppState,
    accounts: Arc<Accounts>,
    clock: Arc<FixedClock>,
    _db: TestDb,
}

impl Fixture {
    async fn new(backend: mydia_db::Backend) -> Fixture {
        let test_db = TestDb::migrated(backend).await;
        let env = HashMap::from([
            ("ENABLE_REMOTE_ACCESS".to_owned(), "false".to_owned()),
            ("GUARDIAN_SECRET_KEY".to_owned(), SECRET.to_owned()),
            ("SECRET_KEY_BASE".to_owned(), format!("{SECRET}{SECRET}")),
        ]);
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-plugins-frame-config.yml"),
            env,
        };
        let config = ConfigHandle::new(load(&opts, test_db.db()).await.unwrap(), opts);
        let clock = Arc::new(FixedClock::new(
            DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap(),
        ));
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(16),
            clock: clock.clone(),
            config,
        };
        let plugins =
            Arc::new(ConfiguredPluginsFeature::new(Arc::new(FakeRuntime))) as Arc<dyn Feature>;
        let features: Vec<Arc<dyn Feature>> = vec![Arc::new(AccountsFeature), plugins.clone()];
        let mut services = ServicesBuilder::default();
        for feature in &features {
            feature.provide(&ctx, &mut services).unwrap();
        }
        let state = AppState {
            db: ctx.db,
            events: ctx.events,
            config: ctx.config,
            clock: ctx.clock,
            services: services.build(),
            settings: Arc::new(SettingsRegistry::default()),
        };
        let accounts = state.services.get::<Accounts>().unwrap();
        let router = api_router(state.clone(), &features)
            .merge(plugins.browser_routes().with_state(state.clone()));
        Fixture {
            router,
            state,
            accounts,
            clock,
            _db: test_db,
        }
    }

    async fn install_page_plugin(&self) {
        let manifest = json!({
            "slug": SLUG,
            "name": "Frame Plugin",
            "version": "1.0.0",
            "description": "A plugin with a page",
            "author": "Mydia",
            "capabilities": {
                "events:subscribe": ["media_item.added"],
                "surfaces:page": true
            },
            "page": {"title": "Test Page", "icon": "hero-film"}
        });
        let service = self.state.services.get::<PluginsService>().unwrap();
        service
            .install_sideload(manifest, b"fake-wasm".to_vec(), true, None)
            .await
            .unwrap();
    }

    async fn user(&self, username: &str, password: Option<&str>) -> Uuid {
        self.accounts
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: None,
                role: Role::User,
                password: password.map(str::to_owned),
            })
            .await
            .unwrap()
            .id
    }

    async fn page_session(&self, user_id: Uuid) -> (String, String) {
        let (access, _) = self.accounts.issue_access_token(user_id, None);
        let res = self
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/v1/plugins/{SLUG}/page-session"))
                    .header("authorization", format!("Bearer {access}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        (
            body["frame_token"].as_str().unwrap().to_owned(),
            body["session_id"].as_str().unwrap().to_owned(),
        )
    }

    async fn page(&self, frame_token: &str) -> (StatusCode, String) {
        let res = self
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!(
                        "/plugins/{SLUG}/app/echo?frame_token={frame_token}"
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&bytes).into_owned())
    }

    async fn credential(&self, user_id: Uuid) -> Option<String> {
        let auth = self.state.services.get::<dyn Authenticator>().unwrap();
        auth.credential_fingerprint(user_id).await.unwrap()
    }
}

#[tokio::test]
async fn frame_token_binds_to_the_password_hash_fingerprint() {
    for backend in backends() {
        let f = Fixture::new(backend).await;
        f.install_page_plugin().await;
        let user_id = f.user("frame-user", Some("password1")).await;

        let before = f.credential(user_id).await.unwrap();
        assert_eq!(before.len(), 16);
        assert!(
            before
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "{before}"
        );
        assert_ne!(before, NO_PASSWORD_FINGERPRINT);

        let (token, _) = f.page_session(user_id).await;
        let claims =
            frame_token::verify_claims(&f.state.config, Some(&token), f.clock.now()).unwrap();
        assert_eq!(claims.credential, before);
        let (status, body) = f.page(&token).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "page body");

        // A password change invalidates the token at once.
        f.accounts
            .set_password(user_id, "new-password-2")
            .await
            .unwrap();
        let after_password = f.credential(user_id).await.unwrap();
        assert_ne!(after_password, before);
        let (status, _) = f.page(&token).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);

        // The re-minted token binds to the new fingerprint.
        let (token, _) = f.page_session(user_id).await;
        let claims =
            frame_token::verify_claims(&f.state.config, Some(&token), f.clock.now()).unwrap();
        assert_eq!(claims.credential, after_password);
        let (status, _) = f.page(&token).await;
        assert_eq!(status, StatusCode::OK);

        // A profile change moves updated_at but leaves the token valid.
        f.clock.advance(TimeDelta::minutes(2));
        f.accounts
            .update_profile(
                user_id,
                ProfileUpdate {
                    display_name: Some("Renamed User".to_owned()),
                    avatar_url: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(f.credential(user_id).await.unwrap(), after_password);
        let (status, _) = f.page(&token).await;
        assert_eq!(status, StatusCode::OK);

        // Elixir hashes the empty string for an account without a password.
        let passwordless = f.user("frame-oidc", None).await;
        assert_eq!(
            f.credential(passwordless).await.as_deref(),
            Some(NO_PASSWORD_FINGERPRINT)
        );
        assert_eq!(f.credential(Uuid::new_v4()).await, None);
    }
}
