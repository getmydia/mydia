//! Profile two-factor enrolment, recovery-code generation/regeneration and the
//! recovery-code DB table.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

mod common;

use axum::http::StatusCode;
use common::{App, backends_or_sqlite};
use mydia_accounts::crypto::totp;
use mydia_accounts::entities::user_recovery_codes;
use mydia_core::auth::Role;
use mydia_core::clock::Clock as _;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use serde_json::json;

fn base32_decode(input: &str) -> Vec<u8> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut value = 0u32;
    let mut bits = 0u32;
    let mut out = Vec::new();
    for byte in input.bytes() {
        let index = ALPHABET.iter().position(|&a| a == byte).unwrap() as u32;
        value = (value << 5) | index;
        bits += 5;
        while bits >= 8 {
            bits -= 8;
            out.push((value >> bits) as u8);
            value &= (1u32 << bits) - 1;
        }
    }
    out
}

async fn post(
    app: &App,
    path: &str,
    body: serde_json::Value,
    cookie: Option<&str>,
) -> common::Resp {
    app.json("POST", path, body, cookie).await
}

#[tokio::test]
async fn setup_confirm_generates_recovery_codes_and_regenerates() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let id = app.create_user("alice", Role::User, "password1").await;
        let cookie = app.session_for("alice", "password1").await;

        // Setup rejects a wrong password and returns a base32 secret + URI.
        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/setup",
            json!({"password": "wrong"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);

        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/setup",
            json!({"password": "password1"}),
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
        let secret = base32_decode(&secret_b32);
        assert_eq!(secret.len(), 20);

        let row = app.user_row(id).await;
        assert!(row.totp_secret_encrypted.is_some());
        assert!(row.totp_enabled_at.is_none());

        let code = totp::verification_code(&secret, app.clock.now()).unwrap();
        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/confirm",
            json!({"code": "000000"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);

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
        assert!(row.totp_enabled_at.is_some());
        assert!(row.totp_last_used_at.is_some());
        let stored = user_recovery_codes::Entity::find()
            .filter(user_recovery_codes::Column::UserId.eq(mydia_db::types::DbUuid(id)))
            .all(app.state.db.conn())
            .await
            .unwrap();
        assert_eq!(stored.len(), 10);
        assert!(stored.iter().all(|c| c.used_at.is_none()));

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

        // Regenerating replaces all codes; old unused codes stop working.
        let old_unused = codes[1].as_str().unwrap().to_owned();
        let res = post(
            &app,
            "/api/v1/accounts/me/recovery-codes",
            json!({"password": "wrong"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        let res = post(
            &app,
            "/api/v1/accounts/me/recovery-codes",
            json!({"password": "password1"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let fresh = res.body["recovery_codes"].as_array().unwrap();
        assert_eq!(fresh.len(), 10);
        assert!(!fresh.iter().any(|c| c.as_str() == Some(first.as_str())));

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

        // Disabling clears the second factor and recovery codes.
        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/disable",
            json!({"password": "wrong"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/disable",
            json!({"password": "password1"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT, "{}", res.body);
        let row = app.user_row(id).await;
        assert!(row.totp_secret_encrypted.is_none());
        assert!(row.totp_enabled_at.is_none());
        let stored = user_recovery_codes::Entity::find()
            .filter(user_recovery_codes::Column::UserId.eq(mydia_db::types::DbUuid(id)))
            .all(app.state.db.conn())
            .await
            .unwrap();
        assert!(stored.is_empty());
    }
}

#[tokio::test]
async fn regenerate_requires_totp_enabled() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let _id = app.create_user("bob", Role::User, "password1").await;
        let cookie = app.session_for("bob", "password1").await;
        let res = post(
            &app,
            "/api/v1/accounts/me/recovery-codes",
            json!({"password": "password1"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(
            res.body["error"]["message"],
            "Two-factor authentication is not enabled"
        );

        let res = post(
            &app,
            "/api/v1/accounts/me/2fa/confirm",
            json!({"code": "123456"}),
            Some(&cookie),
        )
        .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);
        assert_eq!(res.body["error"]["message"], "Start two-factor setup first");
    }
}
