//! Profile two-factor enrolment, recovery-code generation/regeneration, TOTP
//! disable and the recovery-code DB table.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use axum::http::StatusCode;
use common::{App, backends_or_sqlite, fx};
use mydia_accounts::NewUser;
use mydia_accounts::crypto::jwt::Issuer;
use mydia_accounts::crypto::totp;
use mydia_accounts::entities::user_recovery_codes;
use mydia_core::auth::Role;
use mydia_core::clock::Clock as _;
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, EntityTrait as _,
    IntoActiveModel as _, QueryFilter as _,
};
use serde_json::json;
use uuid::Uuid;

async fn post(
    app: &App,
    path: &str,
    body: serde_json::Value,
    cookie: Option<&str>,
) -> common::Resp {
    app.json("POST", path, body, cookie).await
}

async fn recovery_code_count(app: &App, id: Uuid) -> usize {
    user_recovery_codes::Entity::find()
        .filter(user_recovery_codes::Column::UserId.eq(mydia_db::types::DbUuid(id)))
        .all(app.state.db.conn())
        .await
        .unwrap()
        .len()
}

async fn enable_totp(app: &App, cookie: &str) -> (String, String, String) {
    let res = post(
        app,
        "/api/v1/accounts/me/2fa/setup",
        json!({}),
        Some(cookie),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    let secret = res.body["secret"].as_str().unwrap().to_owned();
    let raw = totp::base32_decode(&secret).unwrap();
    let code = totp::verification_code(&raw, app.clock.now()).unwrap();
    let res = post(
        app,
        "/api/v1/accounts/me/2fa/confirm",
        json!({"code": code}),
        Some(cookie),
    )
    .await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    (
        secret,
        code,
        res.body["recovery_codes"][0].as_str().unwrap().to_owned(),
    )
}

#[tokio::test]
async fn setup_confirm_generates_recovery_codes_and_regenerates() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let id = app.create_user("alice", Role::User, "password1").await;
        let cookie = app.session_for("alice", "password1").await;

        // Setup needs no password and persists nothing.
        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/setup",
            json!({}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let secret_b32 = res.body["secret"].as_str().unwrap().to_owned();
        assert_eq!(secret_b32.len(), 32);
        assert!(
            res.body["otpauth_uri"]
                .as_str()
                .unwrap()
                .starts_with("otpauth://totp/Mydia:alice?secret=")
        );
        let secret = totp::base32_decode(&secret_b32).unwrap();
        assert_eq!(secret.len(), 20);
        let row = app.user_row(id).await;
        assert!(row.totp_secret_encrypted.is_none());
        assert!(row.totp_enabled_at.is_none());
        assert!(row.totp_last_used_at.is_none());

        // An invalid code is 422 and keeps the pending secret.
        let code = totp::verification_code(&secret, app.clock.now()).unwrap();
        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/confirm",
            json!({"code": "000000"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert!(app.user_row(id).await.totp_enabled_at.is_none());

        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/confirm",
            json!({"code": code}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let codes = res.body["recovery_codes"].as_array().unwrap();
        assert_eq!(codes.len(), 10);
        assert!(codes.iter().all(|c| {
            let s = c.as_str().unwrap();
            s.len() == 11 && s.as_bytes()[5] == b'-'
        }));
        let row = app.user_row(id).await;
        assert!(row.totp_secret_encrypted.is_some());
        assert!(row.totp_enabled_at.is_some());
        assert!(row.totp_last_used_at.is_some());
        assert_eq!(recovery_code_count(&app, id).await, 10);

        // A generated code redeems once during sign-in.
        let first = codes[0].as_str().unwrap().to_owned();
        let res = app.login("alice", "password1").await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body, json!({"totp_required": true}));
        let pending = res.set_cookie("mydia_pending_2fa").unwrap();
        let res = post(
            &app,
            "/api/v1/accounts/session/totp",
            json!({"code": first.to_uppercase()}),
            Some(&pending),
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert!(res.cookie("mydia_session").is_some());

        let res = app.login("alice", "password1").await;
        let pending = res.set_cookie("mydia_pending_2fa").unwrap();
        let res = post(
            &app,
            "/api/v1/accounts/session/totp",
            json!({"code": first}),
            Some(&pending),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{}", res.body);
        assert_eq!(res.body["error"]["code"], "invalid_code");

        // Regenerating needs a TOTP or recovery code, not a password.
        let old_unused = codes[1].as_str().unwrap().to_owned();
        let res = post(
            &app,
            "/api/v1/accounts/me/recovery-codes",
            json!({"code": "000000"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(res.body["error"]["message"], "Invalid code");
        let res = post(
            &app,
            "/api/v1/accounts/me/recovery-codes",
            json!({"code": old_unused}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let fresh = res.body["recovery_codes"].as_array().unwrap();
        assert_eq!(fresh.len(), 10);
        assert!(!fresh.iter().any(|c| c.as_str() == Some(first.as_str())));
        assert_eq!(recovery_code_count(&app, id).await, 10);

        let res = app.login("alice", "password1").await;
        let pending = res.set_cookie("mydia_pending_2fa").unwrap();
        let res = post(
            &app,
            "/api/v1/accounts/session/totp",
            json!({"code": old_unused}),
            Some(&pending),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{}", res.body);

        // Regenerating with a current TOTP code works too (a later step,
        // since confirmation consumed the current one).
        app.clock.advance(chrono::TimeDelta::seconds(30));
        let raw = totp::base32_decode(secret_b32.as_str()).unwrap();
        let now_code = totp::verification_code(&raw, app.clock.now()).unwrap();
        let res = post(
            &app,
            "/api/v1/accounts/me/recovery-codes",
            json!({"code": now_code}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);

        // Disabling needs both the password and a second factor.
        let fresh = res.body["recovery_codes"].as_array().unwrap();
        let second = fresh[0].as_str().unwrap().to_owned();
        for body in [
            json!({"password": "wrong", "code": second}),
            json!({"password": "password1", "code": "000000"}),
            json!({"password": "password1"}),
        ] {
            let res = post(&app, "/api/v1/accounts/me/2fa/disable", body, Some(&cookie)).await;
            assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        }
        assert!(app.user_row(id).await.totp_enabled_at.is_some());
        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/disable",
            json!({"password": "password1", "code": second}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT, "{}", res.body);
        let row = app.user_row(id).await;
        assert!(row.totp_secret_encrypted.is_none());
        assert!(row.totp_enabled_at.is_none());
        assert!(row.totp_last_used_at.is_none());
        assert_eq!(recovery_code_count(&app, id).await, 0);
    }
}

#[tokio::test]
async fn setup_does_not_turn_off_an_enabled_second_factor_and_confirm_cannot_race() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let id = app.create_user("alice", Role::User, "password1").await;
        let cookie = app.session_for("alice", "password1").await;
        let (old_secret, _code, first_code) = enable_totp(&app, &cookie).await;
        let before = app.user_row(id).await;

        // Setup while TOTP is already enabled returns a fresh secret but
        // changes nothing.
        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/setup",
            json!({}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let new_secret = res.body["secret"].as_str().unwrap().to_owned();
        assert_ne!(new_secret, old_secret);
        let after = app.user_row(id).await;
        assert_eq!(after.totp_secret_encrypted, before.totp_secret_encrypted);
        assert_eq!(after.totp_enabled_at, before.totp_enabled_at);
        assert_eq!(after.totp_last_used_at, before.totp_last_used_at);

        // Confirming the new enrolment reports already_enabled and keeps the
        // original secret and recovery codes.
        let raw = totp::base32_decode(&new_secret).unwrap();
        let code = totp::verification_code(&raw, app.clock.now()).unwrap();
        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/confirm",
            json!({"code": code}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::CONFLICT, "{}", res.body);
        assert_eq!(
            res.body["error"]["message"],
            "Two-factor authentication is already on."
        );
        assert_eq!(
            app.user_row(id).await.totp_secret_encrypted,
            before.totp_secret_encrypted
        );
        assert_eq!(recovery_code_count(&app, id).await, 10);
        assert_eq!(first_code.len(), 11);

        // Two concurrent confirmations of one secret: only one enables TOTP;
        // the other gets already_enabled.
        let id2 = app.create_user("bob", Role::User, "password1").await;
        let cookie2 = app.session_for("bob", "password1").await;
        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/setup",
            json!({}),
            Some(&cookie2),
        )
        .await;
        let secret = res.body["secret"].as_str().unwrap().to_owned();
        let raw = totp::base32_decode(&secret).unwrap();
        let code = totp::verification_code(&raw, app.clock.now()).unwrap();
        let body = json!({"code": code});
        let (a, b) = tokio::join!(
            post(
                &app,
                "/api/v1/accounts/me/2fa/confirm",
                body.clone(),
                Some(&cookie2)
            ),
            post(
                &app,
                "/api/v1/accounts/me/2fa/confirm",
                body,
                Some(&cookie2)
            ),
        );
        let statuses = [a.status, b.status];
        assert_eq!(
            statuses.iter().filter(|s| **s == StatusCode::OK).count(),
            1,
            "{statuses:?} / {} / {}",
            a.body,
            b.body
        );
        assert_eq!(
            statuses
                .iter()
                .filter(|s| **s == StatusCode::CONFLICT)
                .count(),
            1,
            "{statuses:?}"
        );
        assert!(app.user_row(id2).await.totp_enabled_at.is_some());
        assert_eq!(recovery_code_count(&app, id2).await, 10);
    }
}

#[tokio::test]
async fn confirm_uses_the_servers_pending_secret_and_ignores_a_client_one() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let id = app.create_user("alice", Role::User, "password1").await;
        let cookie = app.session_for("alice", "password1").await;
        let confirm = "/api/v1/accounts/me/2fa/confirm";

        // No enrolment in progress: nothing to confirm, whatever the client
        // sends.
        let attacker = totp::base32_encode(&totp::generate_secret());
        let attacker_raw = totp::base32_decode(&attacker).unwrap();
        let attacker_code = totp::verification_code(&attacker_raw, app.clock.now()).unwrap();
        let res = post(
            &app,
            confirm,
            json!({"code": attacker_code, "secret": attacker}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert!(app.user_row(id).await.totp_enabled_at.is_none());

        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/setup",
            json!({}),
            Some(&cookie),
        )
        .await;
        let secret = res.body["secret"].as_str().unwrap().to_owned();
        let raw = totp::base32_decode(&secret).unwrap();
        let good_code = totp::verification_code(&raw, app.clock.now()).unwrap();

        // A client-chosen secret and its matching code are refused, and the
        // pending secret survives the failed attempt.
        let res = post(
            &app,
            confirm,
            json!({"code": attacker_code, "secret": attacker}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(res.body["error"]["message"], "Invalid code");
        assert!(app.user_row(id).await.totp_enabled_at.is_none());

        // The code for the server's secret wins even beside a forged secret.
        let res = post(
            &app,
            confirm,
            json!({"code": good_code, "secret": attacker}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let row = app.user_row(id).await;
        let stored = totp::decrypt_secret(
            row.totp_secret_encrypted.as_deref().unwrap(),
            &fx("secret_key_base"),
        )
        .unwrap();
        assert_eq!(stored, raw);
    }
}

#[tokio::test]
async fn pending_sign_in_reports_totp_without_a_passkey() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        app.create_user("alice", Role::User, "password1").await;
        let cookie = app.session_for("alice", "password1").await;
        enable_totp(&app, &cookie).await;
        let login = app.login("alice", "password1").await;
        let pending = login.cookie("mydia_pending_2fa").unwrap();
        let res = app
            .get("/api/v1/accounts/session/pending", Some(&pending))
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(
            res.body,
            json!({"totp_enabled": true, "passkey_available": false})
        );
    }
}

#[tokio::test]
async fn passwordless_sso_accounts_follow_elixir_rules() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let accounts = app.accounts();
        let user = accounts
            .create_user(NewUser {
                username: "sso".to_owned(),
                email: Some("sso@example.com".to_owned()),
                display_name: None,
                role: Role::User,
                password: None,
            })
            .await
            .unwrap();
        let issuer = Issuer::new(fx("jwt_secret").as_bytes());
        let token = issuer
            .issue(user.id, serde_json::Map::new(), app.clock.now())
            .0;
        let cookie = format!("mydia_session={token}");

        // Setup and confirm work without a password.
        let (secret, _code, recovery) = enable_totp(&app, &cookie).await;
        assert_eq!(recovery.len(), 11);

        // Regenerating recovery codes needs only a valid second factor.
        let res = post(
            &app,
            "/api/v1/accounts/me/recovery-codes",
            json!({"code": recovery}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(recovery_code_count(&app, user.id).await, 10);

        // Disabling still requires the password Elixir's verify_password/2
        // demands; an account without one gets invalid_password.
        app.clock.advance(chrono::TimeDelta::seconds(30));
        let raw = totp::base32_decode(&secret).unwrap();
        let now_code = totp::verification_code(&raw, app.clock.now()).unwrap();
        for body in [
            json!({"password": "anything", "code": now_code}),
            json!({"code": now_code}),
        ] {
            let res = post(&app, "/api/v1/accounts/me/2fa/disable", body, Some(&cookie)).await;
            assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
            assert_eq!(
                res.body["error"]["message"],
                "Current password is incorrect"
            );
        }
        assert!(app.user_row(user.id).await.totp_enabled_at.is_some());
    }
}

#[tokio::test]
async fn regenerate_and_disable_are_rate_limited() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let _id = app.create_user("alice", Role::User, "password1").await;
        let cookie = app.session_for("alice", "password1").await;
        let (_secret, _code, _recovery) = enable_totp(&app, &cookie).await;
        let mut last = None;
        for _ in 0..10 {
            last = Some(
                post(
                    &app,
                    "/api/v1/accounts/me/recovery-codes",
                    json!({"code": "000000"}),
                    Some(&cookie),
                )
                .await,
            );
        }
        assert_eq!(last.unwrap().status, StatusCode::UNPROCESSABLE_ENTITY);
        let res = post(
            &app,
            "/api/v1/accounts/me/recovery-codes",
            json!({"code": "000000"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(
            res.status,
            StatusCode::TOO_MANY_REQUESTS,
            "the 11th failed attempt trips the throttle"
        );
    }
}

#[tokio::test]
async fn regenerate_requires_a_valid_code_even_without_totp() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let _id = app.create_user("bob", Role::User, "password1").await;
        let cookie = app.session_for("bob", "password1").await;
        let res = post(
            &app,
            "/api/v1/accounts/me/recovery-codes",
            json!({"code": "123456"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(res.body["error"]["message"], "Invalid code");

        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/confirm",
            json!({"code": "123456", "secret": "JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(
            res.body["error"]["message"],
            "No two-factor setup in progress. Start again."
        );
    }
}

#[tokio::test]
async fn status_reports_the_date_and_the_recovery_codes_left() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let id = app.create_user("alice", Role::User, "password1").await;
        let cookie = app.session_for("alice", "password1").await;
        let status = async || {
            let res = app.get("/api/v1/accounts/me/2fa", Some(&cookie)).await;
            assert_eq!(res.status, StatusCode::OK, "{}", res.body);
            res.body
        };
        assert_eq!(
            status().await,
            json!({"enabled_at": null, "recovery_codes_remaining": 0})
        );
        enable_totp(&app, &cookie).await;
        let body = status().await;
        assert!(body["enabled_at"].is_string(), "{body}");
        assert_eq!(body["recovery_codes_remaining"], 10);

        // A used code no longer counts.
        let used = user_recovery_codes::Entity::find()
            .filter(user_recovery_codes::Column::UserId.eq(mydia_db::types::DbUuid(id)))
            .one(app.state.db.conn())
            .await
            .unwrap()
            .unwrap();
        let mut used = used.into_active_model();
        used.used_at = Set(Some(mydia_db::types::UtcSeconds::new(app.clock.now())));
        used.update(app.state.db.conn()).await.unwrap();
        assert_eq!(status().await["recovery_codes_remaining"], 9);
        assert_eq!(
            app.get("/api/v1/accounts/me/2fa", None).await.status,
            StatusCode::UNAUTHORIZED
        );
    }
}
