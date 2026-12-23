//! The accounts player GraphQL fields (sign-in, token refreshes, API keys)
//! executed through a schema of just this slice's objects, with a fake
//! `DeviceDirectory`, on every backend.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::unused_async,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_graphql::{EmptySubscription, MergedObject, Schema};
use async_trait::async_trait;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use mydia_accounts::entities::{user_recovery_codes, users};
use mydia_accounts::graphql::{AccountsMutation, AccountsQuery};
use mydia_accounts::hooks::{DeviceDirectory, DeviceStatus};
use mydia_accounts::{Accounts, AccountsFeature, NewUser};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, backends};
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_graphql::{GqlCtx, Source, errors, sdl};
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature, ProvideCtx};
use sea_orm::ActiveValue::Set;
use sea_orm::{ActiveModelTrait as _, EntityTrait as _};
use serde_json::{Map, Value, json};
use uuid::Uuid;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/auth.json")).unwrap()
}

fn fx(key: &str) -> String {
    fixture()[key].as_str().unwrap().to_owned()
}

fn at(ts: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(ts, 0).unwrap()
}

fn payload(token: &str) -> Map<String, Value> {
    let part = token.split('.').nth(1).unwrap();
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(part)
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[derive(MergedObject, Default)]
#[graphql(name = "RootQueryType")]
struct Query(AccountsQuery);

#[derive(MergedObject, Default)]
#[graphql(name = "RootMutationType")]
struct Mutation(AccountsMutation);

type TestSchema = Schema<Query, Mutation, EmptySubscription>;

fn schema() -> TestSchema {
    Schema::build(Query::default(), Mutation::default(), EmptySubscription)
        .disable_suggestions()
        .finish()
}

/// Devices the tests know; one device token is valid.
struct FakeDevices {
    device: Uuid,
    revoked: Mutex<bool>,
    touched: Mutex<u32>,
}

#[async_trait]
impl DeviceDirectory for FakeDevices {
    async fn login_device(
        &self,
        _user_id: Uuid,
        client_device_id: Option<&str>,
        _name: Option<&str>,
        _platform: Option<&str>,
    ) -> Result<Uuid, String> {
        assert!(client_device_id.is_some());
        Ok(self.device)
    }

    async fn device_active(&self, _device_id: Uuid) -> Result<bool, String> {
        Ok(!*self.revoked.lock().unwrap())
    }

    async fn device_status(&self, device_id: Uuid, _user_id: Uuid) -> Result<DeviceStatus, String> {
        Ok(if device_id != self.device {
            DeviceStatus::NotFound
        } else if *self.revoked.lock().unwrap() {
            DeviceStatus::Revoked
        } else {
            DeviceStatus::Active
        })
    }

    async fn verify_device_token(&self, token: &str) -> Result<Option<(Uuid, Uuid)>, String> {
        Ok((token == "good-device-token").then_some((self.device, Uuid::nil())))
    }

    async fn touch(&self, _device_id: Uuid) {
        *self.touched.lock().unwrap() += 1;
    }

    fn remote_access_enabled(&self) -> bool {
        true
    }
}

struct App {
    state: AppState,
    schema: TestSchema,
    devices: Arc<FakeDevices>,
    clock: Arc<FixedClock>,
    _db: TestDb,
}

const IP: IpAddr = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));

impl App {
    async fn new(backend: Backend, with_devices: bool) -> App {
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
        let clock = Arc::new(FixedClock::new(at(fixture()["totp_time"]
            .as_i64()
            .unwrap())));
        let ctx = ProvideCtx {
            db: test_db.db().clone(),
            events: EventBus::new(16),
            clock: clock.clone(),
            config,
        };
        let feature = AccountsFeature;
        let mut services = ServicesBuilder::default();
        feature.provide(&ctx, &mut services).unwrap();
        let devices = Arc::new(FakeDevices {
            device: Uuid::new_v4(),
            revoked: Mutex::new(false),
            touched: Mutex::new(0),
        });
        if with_devices {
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
            schema: schema(),
            devices,
            clock,
            _db: test_db,
        }
    }

    fn accounts(&self) -> Arc<Accounts> {
        self.state.services.get::<Accounts>().unwrap()
    }

    async fn create_user(&self, username: &str, role: Role) -> Uuid {
        self.accounts()
            .create_user(NewUser {
                username: username.to_owned(),
                email: Some(format!("{username}@example.com")),
                display_name: Some("Display".to_owned()),
                role,
                password: Some("secret-password".to_owned()),
            })
            .await
            .unwrap()
            .id
    }

    async fn enable_totp(&self, user_id: Uuid) {
        let user = users::Entity::find_by_id(DbUuid(user_id))
            .one(self.state.db.conn())
            .await
            .unwrap()
            .unwrap();
        let mut active: users::ActiveModel = user.into();
        active.totp_secret_encrypted = Set(Some(fx("totp_secret_encrypted")));
        active.totp_enabled_at = Set(Some(UtcSeconds::new(at(1_600_000_000))));
        active.update(self.state.db.conn()).await.unwrap();
    }

    /// Runs `query` as `principal` (anonymous when `None`) over HTTP and
    /// returns the JSON body as `/api/graphql` writes it.
    async fn run(&self, query: &str, principal: Option<Principal>) -> Value {
        let ctx = GqlCtx::new(self.state.clone(), principal, Source::Http { ip: IP }, None);
        let mut resp = self
            .schema
            .execute(async_graphql::Request::new(query).data(ctx))
            .await;
        errors::absinthe_compat(&mut resp);
        errors::to_json(&resp)
    }

    async fn anon(&self, query: &str) -> Value {
        self.run(query, None).await
    }

    fn principal(user: Uuid, method: AuthMethod) -> Principal {
        Principal::new(user, Role::User, Restrictions::default(), None, method)
    }
}

fn login_query(username: &str, password: &str) -> String {
    format!(
        r#"mutation {{ login(input: {{username: "{username}", password: "{password}",
            deviceId: "dev-1", deviceName: "Pixel", platform: "android"}}) {{
            token expiresIn totpRequired challengeToken
            user {{ id username email displayName }} }} }}"#
    )
}

fn message(body: &Value) -> &str {
    body["errors"][0]["message"].as_str().unwrap()
}

#[tokio::test]
async fn login_returns_token_with_device_id() {
    for backend in backends() {
        let app = App::new(backend, true).await;
        let id = app.create_user("alice", Role::User).await;
        let body = app.anon(&login_query("alice", "secret-password")).await;
        assert!(body.get("errors").is_none(), "{body}");
        let login = &body["data"]["login"];
        assert_eq!(login["totpRequired"], false);
        assert_eq!(login["challengeToken"], Value::Null);
        assert_eq!(login["expiresIn"], 2_592_000);
        assert_eq!(login["user"]["id"], id.to_string());
        assert_eq!(login["user"]["username"], "alice");
        assert_eq!(login["user"]["email"], "alice@example.com");
        assert_eq!(login["user"]["displayName"], "Display");
        let claims = payload(login["token"].as_str().unwrap());
        assert_eq!(claims["device_id"], app.devices.device.to_string());
        assert_eq!(claims["sub"], id.to_string());
        assert_eq!(claims["typ"], "access");

        // By email too: the GraphQL resolver is the one place with the fallback.
        let body = app
            .anon(&login_query("alice@example.com", "secret-password"))
            .await;
        assert!(body.get("errors").is_none(), "{body}");
        assert_eq!(body["data"]["login"]["user"]["username"], "alice");

        // Without a DeviceDirectory the token has no device.
        let bare = App::new(backend, false).await;
        bare.create_user("bob", Role::User).await;
        let body = bare.anon(&login_query("bob", "secret-password")).await;
        let claims = payload(body["data"]["login"]["token"].as_str().unwrap());
        assert!(!claims.contains_key("device_id"));
    }
}

#[tokio::test]
async fn login_wrong_password_message_matches_elixir() {
    for backend in backends() {
        let app = App::new(backend, true).await;
        app.create_user("alice", Role::User).await;
        let body = app.anon(&login_query("alice", "nope")).await;
        assert_eq!(message(&body), "Invalid username or password");
        assert_eq!(body["data"]["login"], Value::Null);
        let body = app.anon(&login_query("ghost", "nope")).await;
        assert_eq!(message(&body), "Invalid username or password");

        // The username bucket allows ten attempts.
        for _ in 0..9 {
            app.anon(&login_query("alice", "nope")).await;
        }
        let body = app.anon(&login_query("alice", "nope")).await;
        assert_eq!(
            message(&body),
            "Too many login attempts. Please try again later."
        );
    }
}

#[tokio::test]
async fn login_with_totp_then_verify() {
    for backend in backends() {
        let app = App::new(backend, true).await;
        let id = app.create_user("alice", Role::User).await;
        app.enable_totp(id).await;
        let body = app.anon(&login_query("alice", "secret-password")).await;
        assert!(body.get("errors").is_none(), "{body}");
        let login = &body["data"]["login"];
        assert_eq!(login["totpRequired"], true);
        assert_eq!(login["token"], Value::Null);
        assert_eq!(login["user"], Value::Null);
        let challenge = login["challengeToken"].as_str().unwrap().to_owned();
        let claims = payload(&challenge);
        assert_eq!(claims["typ"], "totp_challenge");
        assert_eq!(
            claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(),
            300
        );
        assert_eq!(claims["device_name"], "Pixel");

        let verify = |code: &str, challenge: &str| {
            format!(
                r#"mutation {{ verifyTotp(input: {{challengeToken: "{challenge}", code: "{code}"}}) {{
                    token expiresIn totpRequired user {{ username }} }} }}"#
            )
        };
        let body = app.anon(&verify("000000", &challenge)).await;
        assert_eq!(message(&body), "Invalid code");
        let body = app.anon(&verify(&fx("totp_code"), "garbage")).await;
        assert_eq!(message(&body), "Sign-in expired, please try again");
        // A pending REST token is not a challenge.
        let body = app.anon(&verify(&fx("totp_code"), &fx("token"))).await;
        assert_eq!(message(&body), "Sign-in expired, please try again");

        let body = app.anon(&verify(&fx("totp_code"), &challenge)).await;
        assert!(body.get("errors").is_none(), "{body}");
        let done = &body["data"]["verifyTotp"];
        assert_eq!(done["totpRequired"], false);
        assert_eq!(done["user"]["username"], "alice");
        let claims = payload(done["token"].as_str().unwrap());
        assert_eq!(claims["device_id"], app.devices.device.to_string());

        // An expired challenge is refused.
        app.clock
            .set(at(fixture()["totp_time"].as_i64().unwrap() + 400));
        let body = app.anon(&verify(&fx("totp_code"), &challenge)).await;
        assert_eq!(message(&body), "Sign-in expired, please try again");
    }
}

#[tokio::test]
async fn recovery_code_verifies_a_challenge() {
    for backend in backends() {
        let app = App::new(backend, true).await;
        let id = app.create_user("alice", Role::User).await;
        app.enable_totp(id).await;
        user_recovery_codes::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            user_id: Set(DbUuid(id)),
            code_hash: Set(fx("recovery_code_hash")),
            used_at: Set(None),
            inserted_at: Set(UtcSeconds::new(at(1_600_000_000))),
        }
        .insert(app.state.db.conn())
        .await
        .unwrap();
        let body = app.anon(&login_query("alice", "secret-password")).await;
        let challenge = body["data"]["login"]["challengeToken"].as_str().unwrap();
        let query = format!(
            r#"mutation {{ verifyTotp(input: {{challengeToken: "{challenge}", code: "{}"}}) {{ token }} }}"#,
            fx("recovery_code")
        );
        let body = app.anon(&query).await;
        assert!(body["data"]["verifyTotp"]["token"].is_string(), "{body}");
        let body = app.anon(&query).await;
        assert_eq!(message(&body), "Invalid code");
    }
}

#[tokio::test]
async fn refresh_media_token_rejects_revoked_device() {
    for backend in backends() {
        let app = App::new(backend, true).await;
        let user = app.create_user("alice", Role::User).await;
        let (token, _) = app
            .accounts()
            .issue_media_token(app.devices.device, user, &["stream"]);
        let query = |t: &str| {
            format!(
                r#"mutation {{ refreshMediaToken(token: "{t}") {{ token expiresAt permissions }} }}"#
            )
        };
        let body = app.anon(&query(&token)).await;
        assert!(body.get("errors").is_none(), "{body}");
        let fresh = &body["data"]["refreshMediaToken"];
        assert_eq!(fresh["permissions"], json!(["stream"]));
        let claims = payload(fresh["token"].as_str().unwrap());
        assert_eq!(claims["typ"], "media_access");
        assert_eq!(claims["sub"], app.devices.device.to_string());
        let expires = fresh["expiresAt"].as_str().unwrap();
        assert!(
            expires.ends_with('Z') && !expires.contains('.'),
            "{expires}"
        );

        let body = app.anon(&query("garbage")).await;
        assert_eq!(message(&body), "Invalid token");
        // An access token is not a media token.
        let body = app.anon(&query(&fx("token"))).await;
        assert_eq!(message(&body), "Invalid token");

        let (other, _) = app
            .accounts()
            .issue_media_token(Uuid::new_v4(), user, &["stream"]);
        let body = app.anon(&query(&other)).await;
        assert_eq!(message(&body), "Device not found");

        *app.devices.revoked.lock().unwrap() = true;
        let body = app.anon(&query(&token)).await;
        assert_eq!(message(&body), "Device has been revoked");
        assert_eq!(body["data"]["refreshMediaToken"], Value::Null);
    }
}

#[tokio::test]
async fn refresh_access_token_with_device_token() {
    for backend in backends() {
        let app = App::new(backend, true).await;
        let query = |t: &str| {
            format!(
                r#"mutation {{ refreshAccessToken(deviceToken: "{t}") {{ token expiresAt }} }}"#
            )
        };
        let body = app.anon(&query("good-device-token")).await;
        assert!(body.get("errors").is_none(), "{body}");
        let fresh = &body["data"]["refreshAccessToken"];
        let claims = payload(fresh["token"].as_str().unwrap());
        assert_eq!(claims["device_id"], app.devices.device.to_string());
        assert_eq!(claims["typ"], "access");
        assert_eq!(*app.devices.touched.lock().unwrap(), 1);

        // Failures count; successes do not.
        for _ in 0..10 {
            let body = app.anon(&query("bad")).await;
            assert_eq!(message(&body), "Invalid or revoked device token");
        }
        let body = app.anon(&query("bad")).await;
        assert_eq!(message(&body), "Too many refresh attempts, try again later");
        let body = app.anon(&query("good-device-token")).await;
        assert_eq!(message(&body), "Too many refresh attempts, try again later");
    }
}

#[tokio::test]
async fn api_key_mutations_round_trip() {
    for backend in backends() {
        let app = App::new(backend, true).await;
        let alice = app.create_user("alice", Role::User).await;
        let bob = app.create_user("bob", Role::User).await;
        let as_alice = || Some(App::principal(alice, AuthMethod::Bearer));
        let as_bob = || Some(App::principal(bob, AuthMethod::Bearer));

        let body = app.run("{ apiKeys { id } }", None).await;
        assert_eq!(message(&body), "Authentication required");

        let create = r#"mutation { createApiKey(name: "ci", permissions: ["read"],
            expiresAt: "2030-01-02T03:04:05Z") {
            key apiKey { id name keyPrefix permissions expiresAt revokedAt lastUsedAt insertedAt } } }"#;
        let body = app.run(create, as_alice()).await;
        assert!(body.get("errors").is_none(), "{body}");
        let created = &body["data"]["createApiKey"];
        let key = created["key"].as_str().unwrap();
        assert!(key.starts_with("mydia_"), "{key}");
        let api_key = &created["apiKey"];
        assert_eq!(api_key["name"], "ci");
        assert_eq!(api_key["permissions"], json!(["read"]));
        assert_eq!(api_key["expiresAt"], "2030-01-02T03:04:05Z");
        assert_eq!(api_key["revokedAt"], Value::Null);
        assert!(key.starts_with(api_key["keyPrefix"].as_str().unwrap()));
        let id = api_key["id"].as_str().unwrap().to_owned();

        // Default permissions.
        let body = app
            .run(
                r#"mutation { createApiKey(name: "d") { apiKey { permissions } } }"#,
                as_alice(),
            )
            .await;
        assert_eq!(
            body["data"]["createApiKey"]["apiKey"]["permissions"],
            json!(["read", "write"])
        );
        // A blank name fails with the changeset in `details`.
        let body = app
            .run(r#"mutation { createApiKey(name: "") { key } }"#, as_alice())
            .await;
        assert_eq!(message(&body), "Failed to create API key");
        assert_eq!(
            body["errors"][0]["details"],
            json!({"name": ["can't be blank"]})
        );
        assert_eq!(body["data"]["createApiKey"], Value::Null);
        // Permissions are restricted to read, write and admin
        // (`ApiKey.changeset/2` `validate_permissions/1`); the invalid ones
        // are listed in Elixir's `inspect` form.
        let body = app
            .run(
                r#"mutation { createApiKey(name: "bad", permissions: ["Admin", "read", "extra"]) { key } }"#,
                as_alice(),
            )
            .await;
        assert_eq!(message(&body), "Failed to create API key");
        assert_eq!(
            body["errors"][0]["details"],
            json!({"permissions": ["contains invalid permissions: [\"Admin\", \"extra\"]"]})
        );
        assert_eq!(body["data"]["createApiKey"], Value::Null);
        // A media token cannot mint keys.
        let body = app
            .run(create, Some(App::principal(alice, AuthMethod::MediaToken)))
            .await;
        assert!(
            message(&body).starts_with("API keys cannot be created"),
            "{body}"
        );

        let body = app.run("{ apiKeys { id name } }", as_alice()).await;
        assert_eq!(body["data"]["apiKeys"].as_array().unwrap().len(), 2);
        let body = app.run("{ apiKeys { id } }", as_bob()).await;
        assert_eq!(body["data"]["apiKeys"], json!([]));

        let revoke = format!(r#"mutation {{ revokeApiKey(id: "{id}") {{ id revokedAt }} }}"#);
        let delete = format!(r#"mutation {{ deleteApiKey(id: "{id}") }}"#);
        let body = app.run(&revoke, as_bob()).await;
        assert_eq!(message(&body), "forbidden");
        let body = app.run(&delete, as_bob()).await;
        assert_eq!(message(&body), "forbidden");
        let body = app.run(&revoke, None).await;
        assert_eq!(message(&body), "Authentication required");
        let body = app
            .run(
                &format!(
                    r#"mutation {{ revokeApiKey(id: "{}") {{ id }} }}"#,
                    Uuid::new_v4()
                ),
                as_alice(),
            )
            .await;
        assert_eq!(message(&body), "not_found");

        let body = app.run(&revoke, as_alice()).await;
        assert!(
            body["data"]["revokeApiKey"]["revokedAt"].is_string(),
            "{body}"
        );
        let body = app.run(&delete, as_alice()).await;
        assert_eq!(body["data"]["deleteApiKey"], true);
        let body = app.run(&delete, as_alice()).await;
        assert_eq!(message(&body), "not_found");
    }
}

#[test]
fn sdl_matches_elixir_for_accounts_types() {
    let parity = include_str!("../PARITY.toml");
    let snapshot = include_str!("../../../../parity/graphql/schema.graphql");
    let mut names = BTreeSet::new();
    for line in parity.lines() {
        let Some(id) = line.strip_prefix("id = \"gql:") else {
            continue;
        };
        let (ty, field) = id.trim_end_matches('"').split_once('.').unwrap();
        names.insert(
            if matches!(ty, "Query" | "Mutation") {
                field
            } else {
                ty
            }
            .to_owned(),
        );
    }
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    assert!(names.len() > 15, "{names:?}");
    let ours = sdl::canonicalize(&schema().sdl()).unwrap();
    let theirs = sdl::canonicalize(snapshot).unwrap();
    let (ours, theirs) = (
        sdl::definitions(&ours, &names),
        sdl::definitions(&theirs, &names),
    );
    assert!(ours.len() >= names.len(), "{ours:#?}");
    assert_eq!(ours, theirs);
}
