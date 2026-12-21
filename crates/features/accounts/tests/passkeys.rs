//! Passkeys: `WebAuthn` ceremony, persistence, sign-in and profile REST endpoints.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use common::{App, AttestationFormat, SoftAuthenticator, b64, backends_or_sqlite};
use mydia_accounts::AccountsError;
use mydia_core::auth::Role;
use serde_json::{Value, json};

#[tokio::test]
async fn registration_requires_password_and_stores_credentials() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let accounts = app.accounts();
        let user_id = app.create_user("alice", Role::User, "password1").await;

        let error = accounts
            .begin_passkey_registration(user_id, "wrong", "mydia.test", "https://mydia.test")
            .await
            .unwrap_err();
        assert!(
            matches!(&error, AccountsError::Invalid { message, .. } if message == "Current password is incorrect"),
            "{error:?}"
        );

        let (challenge, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        assert_eq!(options["rp"], json!({"id": "mydia.test", "name": "Mydia"}));
        assert_eq!(options["user"]["id"], b64(user_id.as_bytes()));
        assert_eq!(options["user"]["name"], "alice");
        assert_eq!(options["user"]["displayName"], "alice");
        assert_eq!(options["attestation"], "none");
        assert_eq!(options["authenticatorSelection"]["residentKey"], "required");
        assert_eq!(
            options["authenticatorSelection"]["userVerification"],
            "preferred"
        );
        assert_eq!(
            options["pubKeyCredParams"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["alg"].as_i64().unwrap())
                .collect::<Vec<_>>(),
            vec![-7, -257]
        );
        assert_eq!(options["excludeCredentials"], json!([]));

        let authn = SoftAuthenticator::new().for_user(user_id);
        let payload = authn.attest(&options, "https://mydia.test");
        let passkey = accounts
            .register_passkey(user_id, &challenge, &payload, Some("Laptop"))
            .await
            .unwrap();
        assert_eq!(passkey.name, "Laptop");
        assert_eq!(passkey.rp_id, "mydia.test");
        assert_eq!(passkey.sign_count, 0);
        assert_eq!(passkey.aaguid, None);
        assert_eq!(passkey.transports, vec!["internal".to_owned()]);
        assert_eq!(passkey.credential_id, authn.credential_id());

        let listed = accounts.list_passkeys(user_id).await.unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, passkey.id);
        assert!(
            accounts
                .has_passkeys_for_rp(user_id, "mydia.test")
                .await
                .unwrap()
        );
        assert!(
            !accounts
                .has_passkeys_for_rp(user_id, "other.test")
                .await
                .unwrap()
        );

        // Existing passkeys on this host are excluded from a new ceremony.
        let (_, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        assert_eq!(
            options["excludeCredentials"][0]["id"],
            authn.credential_id()
        );
        let (_, other) = accounts
            .begin_passkey_registration(user_id, "password1", "other.test", "https://other.test")
            .await
            .unwrap();
        assert_eq!(other["excludeCredentials"], json!([]));

        // Blank names fall back to "Passkey"; over-long names are refused.
        let second = SoftAuthenticator::new().for_user(user_id);
        let (challenge, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        let payload = second.attest(&options, "https://mydia.test");
        let second = accounts
            .register_passkey(user_id, &challenge, &payload, Some("   "))
            .await
            .unwrap();
        assert_eq!(second.name, "Passkey");

        // Re-registering the same authenticator is refused.
        let (challenge, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        let payload = authn.attest(&options, "https://mydia.test");
        let error = accounts
            .register_passkey(user_id, &challenge, &payload, Some("Again"))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, AccountsError::Conflict(message) if message.contains("already has a passkey")),
            "{error:?}"
        );

        // An attestation for another origin is refused and stores nothing.
        let (challenge, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        let payload = SoftAuthenticator::new().attest_with(
            &options,
            "https://mydia.test",
            "https://evil.test",
            None,
        );
        let error = accounts
            .register_passkey(user_id, &challenge, &payload, Some("Evil"))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, AccountsError::Invalid { message, .. } if message == "Passkey not recognised"),
            "{error:?}"
        );
        assert_eq!(accounts.list_passkeys(user_id).await.unwrap().len(), 2);

        let too_long = "a".repeat(101);
        let (challenge, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        let payload = SoftAuthenticator::new().attest(&options, "https://mydia.test");
        let error = accounts
            .register_passkey(user_id, &challenge, &payload, Some(&too_long))
            .await
            .unwrap_err();
        assert!(matches!(error, AccountsError::Invalid { field, .. } if field == "name"));
        let _ = second;
    }
}

#[tokio::test]
async fn registration_accepts_packed_tpm_and_self_attestations() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let accounts = app.accounts();
        let user_id = app.create_user("alice", Role::User, "password1").await;
        for (format, name) in [
            (AttestationFormat::PackedCertificate, "Packed"),
            (AttestationFormat::PackedSelf, "Self"),
            (AttestationFormat::Tpm, "Tpm"),
        ] {
            let (challenge, options) = accounts
                .begin_passkey_registration(
                    user_id,
                    "password1",
                    "mydia.test",
                    "https://mydia.test",
                )
                .await
                .unwrap();
            let authn = SoftAuthenticator::new()
                .for_user(user_id)
                .with_attestation(format);
            let payload = authn.attest(&options, "https://mydia.test");
            let passkey = accounts
                .register_passkey(user_id, &challenge, &payload, Some(name))
                .await
                .unwrap_or_else(|error| panic!("{format:?}: {error:?}"));
            assert_eq!(passkey.credential_id, authn.credential_id());
            assert_eq!(passkey.name, name);

            let (challenge, options) = accounts
                .begin_passkey_registration(
                    user_id,
                    "password1",
                    "mydia.test",
                    "https://mydia.test",
                )
                .await
                .unwrap();
            let forged = SoftAuthenticator::new()
                .for_user(user_id)
                .with_attestation(format)
                .with_invalid_signature();
            let payload = forged.attest(&options, "https://mydia.test");
            let error = accounts
                .register_passkey(user_id, &challenge, &payload, Some(name))
                .await
                .unwrap_err();
            assert!(
                matches!(&error, AccountsError::Invalid { message, .. } if message == "Passkey not recognised"),
                "{format:?}: {error:?}"
            );
        }
        assert_eq!(accounts.list_passkeys(user_id).await.unwrap().len(), 3);
    }
}

#[tokio::test]
async fn assertions_check_challenge_rp_user_handle_and_sign_count() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let accounts = app.accounts();
        let user_id = app.create_user("alice", Role::User, "password1").await;
        let other_id = app.create_user("bob", Role::User, "password1").await;

        let mut authn = SoftAuthenticator::new().for_user(user_id);
        let (challenge, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        let payload = authn.attest(&options, "https://mydia.test");
        accounts
            .register_passkey(user_id, &challenge, &payload, Some("Laptop"))
            .await
            .unwrap();

        // Passwordless options require user verification and list no credentials.
        let (challenge, options) = accounts
            .passkey_authentication_challenge("mydia.test", "https://mydia.test", None)
            .await
            .unwrap();
        assert_eq!(options["userVerification"], "required");
        assert_eq!(options["allowCredentials"], json!([]));
        assert_eq!(options["rpId"], "mydia.test");

        // A valid assertion signs its owner in and advances the counter.
        let payload = authn.assert(&options, "https://mydia.test");
        let signed = accounts
            .authenticate_passkey(&challenge, &payload)
            .await
            .unwrap();
        assert_eq!(signed, user_id);
        let passkeys = accounts.list_passkeys(user_id).await.unwrap();
        assert_eq!(passkeys[0].sign_count, 1);
        assert!(passkeys[0].last_used_at.is_some());

        // A challenge for another origin or a payload without UV is refused.
        let (challenge, options) = accounts
            .passkey_authentication_challenge("mydia.test", "https://mydia.test", None)
            .await
            .unwrap();
        let payload = authn.assert_with(
            &options,
            "https://mydia.test",
            2,
            false,
            None,
            "https://mydia.test",
            None,
        );
        assert!(
            accounts
                .authenticate_passkey(&challenge, &payload)
                .await
                .is_err()
        );
        assert_eq!(
            accounts.list_passkeys(user_id).await.unwrap()[0].sign_count,
            1
        );

        let (challenge, options) = accounts
            .passkey_authentication_challenge("other.test", "https://other.test", None)
            .await
            .unwrap();
        let payload = authn.assert(&options, "https://other.test");
        assert!(
            accounts
                .authenticate_passkey(&challenge, &payload)
                .await
                .is_err()
        );

        // A counter that does not advance (or goes backwards) is refused.
        let (challenge, options) = accounts
            .passkey_authentication_challenge("mydia.test", "https://mydia.test", None)
            .await
            .unwrap();
        let payload = authn.assert_with(
            &options,
            "https://mydia.test",
            5,
            true,
            None,
            "https://mydia.test",
            None,
        );
        accounts
            .authenticate_passkey(&challenge, &payload)
            .await
            .unwrap();
        let (challenge, options) = accounts
            .passkey_authentication_challenge("mydia.test", "https://mydia.test", None)
            .await
            .unwrap();
        let payload = authn.assert_with(
            &options,
            "https://mydia.test",
            3,
            true,
            None,
            "https://mydia.test",
            None,
        );
        assert!(
            accounts
                .authenticate_passkey(&challenge, &payload)
                .await
                .is_err()
        );
        let (challenge, options) = accounts
            .passkey_authentication_challenge("mydia.test", "https://mydia.test", None)
            .await
            .unwrap();
        let payload = authn.assert_with(
            &options,
            "https://mydia.test",
            0,
            true,
            None,
            "https://mydia.test",
            None,
        );
        assert!(
            accounts
                .authenticate_passkey(&challenge, &payload)
                .await
                .is_err()
        );

        // A user handle naming another account is refused.
        let (challenge, options) = accounts
            .passkey_authentication_challenge("mydia.test", "https://mydia.test", None)
            .await
            .unwrap();
        let other_handle = other_id.as_bytes();
        let payload = authn.assert_with(
            &options,
            "https://mydia.test",
            6,
            true,
            None,
            "https://mydia.test",
            Some(other_handle),
        );
        assert!(
            accounts
                .authenticate_passkey(&challenge, &payload)
                .await
                .is_err()
        );

        // Second-factor options list only the user's passkeys on this host
        // and accept an assertion without UV.
        let (challenge, options) = accounts
            .passkey_authentication_challenge("mydia.test", "https://mydia.test", Some(user_id))
            .await
            .unwrap();
        assert_eq!(options["userVerification"], "preferred");
        assert_eq!(options["allowCredentials"][0]["id"], authn.credential_id());
        let payload = authn.assert_with(
            &options,
            "https://mydia.test",
            6,
            false,
            None,
            "https://mydia.test",
            None,
        );
        accounts
            .verify_passkey_second_factor(user_id, &challenge, &payload)
            .await
            .unwrap();
        // Another account's passkey is not accepted for this user.
        assert!(
            accounts
                .verify_passkey_second_factor(other_id, &challenge, &payload)
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn authenticators_that_report_zero_are_accepted() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let accounts = app.accounts();
        let user_id = app.create_user("alice", Role::User, "password1").await;
        let mut authn = SoftAuthenticator::new().for_user(user_id);
        let (challenge, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        let payload = authn.attest(&options, "https://mydia.test");
        accounts
            .register_passkey(user_id, &challenge, &payload, None)
            .await
            .unwrap();
        for _ in 0..2 {
            let (challenge, options) = accounts
                .passkey_authentication_challenge("mydia.test", "https://mydia.test", None)
                .await
                .unwrap();
            let payload = authn.assert_with(
                &options,
                "https://mydia.test",
                0,
                true,
                None,
                "https://mydia.test",
                None,
            );
            accounts
                .authenticate_passkey(&challenge, &payload)
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn rename_and_delete_require_ownership_and_password() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let accounts = app.accounts();
        let user_id = app.create_user("alice", Role::User, "password1").await;
        let other_id = app.create_user("bob", Role::User, "password1").await;
        let authn = SoftAuthenticator::new().for_user(user_id);
        let (challenge, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        let payload = authn.attest(&options, "https://mydia.test");
        let passkey = accounts
            .register_passkey(user_id, &challenge, &payload, Some("Laptop"))
            .await
            .unwrap();

        let renamed = accounts
            .rename_passkey(user_id, &passkey.id.to_string(), "  Phone ")
            .await
            .unwrap();
        assert_eq!(renamed.name, "Phone");
        assert!(matches!(
            accounts.rename_passkey(user_id, &passkey.id.to_string(), " ").await,
            Err(AccountsError::Invalid { field, .. }) if field == "name"
        ));
        assert!(matches!(
            accounts
                .rename_passkey(other_id, &passkey.id.to_string(), "Mine")
                .await,
            Err(AccountsError::NotFound)
        ));
        assert!(matches!(
            accounts
                .rename_passkey(user_id, "not-a-uuid", "Phone")
                .await,
            Err(AccountsError::NotFound)
        ));

        let wrong = accounts
            .delete_passkey(user_id, &passkey.id.to_string(), "wrong")
            .await
            .unwrap_err();
        assert!(
            matches!(&wrong, AccountsError::Invalid { message, .. } if message == "Current password is incorrect")
        );
        assert!(matches!(
            accounts
                .delete_passkey(other_id, &passkey.id.to_string(), "password1")
                .await,
            Err(AccountsError::NotFound)
        ));
        accounts
            .delete_passkey(user_id, &passkey.id.to_string(), "password1")
            .await
            .unwrap();
        assert!(accounts.list_passkeys(user_id).await.unwrap().is_empty());
    }
}

fn passkey_headers() -> Vec<(&'static str, &'static str)> {
    vec![
        ("host", "mydia.test"),
        ("x-forwarded-proto", "https"),
        ("sec-fetch-site", "same-origin"),
    ]
}

async fn post(
    app: &App,
    uri: &str,
    body: Value,
    cookie: Option<&str>,
    headers: &[(&str, &str)],
) -> common::Resp {
    let mut builder = Request::post(uri).header(header::CONTENT_TYPE, "application/json");
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    app.send(builder.body(Body::from(body.to_string())).unwrap())
        .await
}

#[tokio::test]
async fn passwordless_passkey_routes_sets_session_and_enforce_csrf() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let user_id = app.create_user("alice", Role::User, "password1").await;
        let mut authn = SoftAuthenticator::new().for_user(user_id);
        let accounts = app.accounts();
        let (challenge, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        let payload = authn.attest(&options, "https://mydia.test");
        accounts
            .register_passkey(user_id, &challenge, &payload, Some("Laptop"))
            .await
            .unwrap();

        // Cross-site posts are refused.
        let refused = post(
            &app,
            "/auth/passkey/options",
            json!({}),
            None,
            &[
                ("host", "mydia.test"),
                ("x-forwarded-proto", "https"),
                ("sec-fetch-site", "cross-site"),
            ],
        )
        .await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN);

        let headers = passkey_headers();
        let res = post(&app, "/auth/passkey/options", json!({}), None, &headers).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let options = res.body["publicKey"].clone();
        assert_eq!(options["rpId"], "mydia.test");
        assert_eq!(options["userVerification"], "required");
        assert_eq!(options["allowCredentials"], json!([]));
        let cookie = res.cookie("mydia_webauthn").unwrap();
        let set = res.set_cookie("mydia_webauthn").unwrap();
        assert!(
            set.contains("HttpOnly") && set.contains("Max-Age=300"),
            "{set}"
        );

        let assertion = authn.assert(&options, "https://mydia.test");
        let res = post(
            &app,
            "/auth/passkey/login",
            json!({"credential": assertion}),
            Some(&cookie),
            &headers,
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body, json!({"redirect": "/"}));
        assert!(res.cookie("mydia_session").is_some());
        // The challenge cookie is cleared on the response.
        assert!(
            res.set_cookie("mydia_webauthn")
                .unwrap()
                .contains("Max-Age=0")
        );

        // Without a challenge cookie the endpoint says the sign-in expired.
        let res = post(
            &app,
            "/auth/passkey/login",
            json!({"credential": assertion}),
            None,
            &headers,
        )
        .await;
        assert_eq!(res.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            res.body,
            json!({"error": "Sign-in expired, please try again"})
        );

        // An unknown passkey is rejected.
        let res = post(&app, "/auth/passkey/options", json!({}), None, &headers).await;
        let options = res.body["publicKey"].clone();
        let cookie = res.cookie("mydia_webauthn").unwrap();
        let stranger = SoftAuthenticator::new();
        let assertion = {
            let mut stranger = stranger;
            stranger.assert(&options, "https://mydia.test")
        };
        let res = post(
            &app,
            "/auth/passkey/login",
            json!({"credential": assertion}),
            Some(&cookie),
            &headers,
        )
        .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED);
        assert_eq!(res.body, json!({"error": "Passkey not recognised"}));

        // Plain http on a LAN host has no passkeys.
        let res = post(
            &app,
            "/auth/passkey/options",
            json!({}),
            None,
            &[("host", "mydia.lan"), ("sec-fetch-site", "same-origin")],
        )
        .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND, "{}", res.body);
    }
}

#[tokio::test]
async fn passwordless_passkey_login_is_rate_limited() {
    let app = App::new(mydia_db::Backend::Sqlite).await;
    let headers = passkey_headers();
    let mut stranger = SoftAuthenticator::new();
    let mut statuses = Vec::new();
    for _ in 0..12 {
        let res = post(&app, "/auth/passkey/options", json!({}), None, &headers).await;
        let options = res.body["publicKey"].clone();
        let cookie = res.cookie("mydia_webauthn").unwrap();
        let assertion = stranger.assert(&options, "https://mydia.test");
        let res = post(
            &app,
            "/auth/passkey/login",
            json!({"credential": assertion}),
            Some(&cookie),
            &headers,
        )
        .await;
        statuses.push(res.status);
    }
    assert!(
        statuses.contains(&StatusCode::TOO_MANY_REQUESTS),
        "{statuses:?}"
    );
}

#[tokio::test]
async fn disabled_local_auth_turns_passkeys_off() {
    let app = App::with_env(
        mydia_db::Backend::Sqlite,
        &[
            ("LOCAL_AUTH_ENABLED", "false"),
            ("OIDC_ENABLED", "true"),
            ("OIDC_ISSUER", "https://issuer.example.test"),
            ("OIDC_CLIENT_ID", "mydia-client"),
            ("OIDC_CLIENT_SECRET", "secret"),
        ],
        |_| {},
    )
    .await;
    let res = post(
        &app,
        "/auth/passkey/options",
        json!({}),
        None,
        &passkey_headers(),
    )
    .await;
    assert_eq!(res.status, StatusCode::NOT_FOUND);
    assert_eq!(
        res.body,
        json!({"error": "Passkeys are not available here"})
    );
}

#[tokio::test]
async fn second_factor_passkey_routes_complete_a_pending_sign_in() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let user_id = app.create_user("alice", Role::User, "password1").await;
        let mut authn = SoftAuthenticator::new().for_user(user_id);
        let accounts = app.accounts();
        let (challenge, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        let payload = authn.attest(&options, "https://mydia.test");
        accounts
            .register_passkey(user_id, &challenge, &payload, Some("Laptop"))
            .await
            .unwrap();

        // Options need a pending password sign-in.
        let headers = passkey_headers();
        let res = post(
            &app,
            "/auth/login/totp/passkey-options",
            json!({}),
            None,
            &headers,
        )
        .await;
        assert_eq!(res.status, StatusCode::NOT_FOUND);
        assert_eq!(
            res.body,
            json!({"error": "Sign-in expired, please try again"})
        );

        let login = app.login("alice", "password1").await;
        assert_eq!(login.status, StatusCode::OK);
        assert_eq!(login.body["totp_required"], true);
        let pending = login.cookie("mydia_pending_2fa").unwrap();

        let res = post(
            &app,
            "/auth/login/totp/passkey-options",
            json!({}),
            Some(&pending),
            &headers,
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let options = res.body["publicKey"].clone();
        assert_eq!(options["userVerification"], "preferred");
        assert!(options["allowCredentials"].is_array());
        let challenge_cookie = res.cookie("mydia_webauthn").unwrap();

        let assertion = authn.assert_with(
            &options,
            "https://mydia.test",
            2,
            false,
            None,
            "https://mydia.test",
            None,
        );
        let cookie_header = format!("{pending}; {challenge_cookie}");
        let res = post(
            &app,
            "/auth/login/totp/passkey",
            json!({"credential": assertion}),
            Some(&cookie_header),
            &headers,
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body, json!({"redirect": "/"}));
        assert!(res.cookie("mydia_session").is_some());
        assert!(
            res.set_cookie("mydia_pending_2fa")
                .unwrap()
                .contains("Max-Age=0")
        );
        assert!(
            res.set_cookie("mydia_webauthn")
                .unwrap()
                .contains("Max-Age=0")
        );
    }
}

async fn get_with(
    app: &App,
    uri: &str,
    cookie: Option<&str>,
    headers: &[(&str, &str)],
) -> common::Resp {
    let mut builder = Request::get(uri);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    app.send(builder.body(Body::empty()).unwrap()).await
}

#[tokio::test]
async fn bootstrap_reports_whether_passkeys_are_available_on_this_host() {
    // `@passkeys_available` is `PasskeySession.relying_party(conn)` and does
    // not depend on `auth.local_enabled`.
    let app = App::new(mydia_db::Backend::Sqlite).await;
    let bootstrap = "/api/v1/accounts/bootstrap";
    for (headers, expected) in [
        (
            vec![("host", "mydia.test"), ("x-forwarded-proto", "https")],
            true,
        ),
        (vec![("host", "localhost:4000")], true),
        (
            vec![("host", "192.168.1.5"), ("x-forwarded-proto", "https")],
            false,
        ),
        (vec![("host", "mydia.test")], false),
    ] {
        let res = get_with(&app, bootstrap, None, &headers).await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.body["passkeys_available"], expected, "{headers:?}");
    }
}

#[tokio::test]
async fn pending_sign_in_offers_a_passkey_only_to_users_who_have_one() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let pending_url = "/api/v1/accounts/session/pending";
        let headers = passkey_headers();

        // No pending cookie: 401 no_pending_sign_in; a bad one: sign_in_expired.
        let res = get_with(&app, pending_url, None, &headers).await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{}", res.body);
        assert_eq!(res.body["error"]["code"], "no_pending_sign_in");
        let res = get_with(
            &app,
            pending_url,
            Some("mydia_pending_2fa=garbage"),
            &headers,
        )
        .await;
        assert_eq!(res.status, StatusCode::UNAUTHORIZED, "{}", res.body);
        assert_eq!(res.body["error"]["code"], "sign_in_expired");

        let user_id = app.create_user("alice", Role::User, "password1").await;
        let accounts = app.accounts();
        let authn = SoftAuthenticator::new().for_user(user_id);
        let (challenge, options) = accounts
            .begin_passkey_registration(user_id, "password1", "mydia.test", "https://mydia.test")
            .await
            .unwrap();
        let payload = authn.attest(&options, "https://mydia.test");
        accounts
            .register_passkey(user_id, &challenge, &payload, Some("Laptop"))
            .await
            .unwrap();
        let login = app.login("alice", "password1").await;
        let pending = login.cookie("mydia_pending_2fa").unwrap();

        // A passkey for this host (and no authenticator app).
        let res = get_with(&app, pending_url, Some(&pending), &headers).await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(
            res.body,
            json!({"totp_enabled": false, "passkey_available": true})
        );

        // The same account on another host has no passkey there.
        let other = [
            ("host", "other.test"),
            ("x-forwarded-proto", "https"),
            ("sec-fetch-site", "same-origin"),
        ];
        let res = get_with(&app, pending_url, Some(&pending), &other).await;
        assert_eq!(
            res.body,
            json!({"totp_enabled": false, "passkey_available": false})
        );
    }
}

#[tokio::test]
async fn profile_passkey_endpoints_list_add_rename_and_delete() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let user_id = app.create_user("alice", Role::User, "password1").await;
        let cookie = app.session_for("alice", "password1").await;
        let headers = passkey_headers();

        let list = app.get("/api/v1/accounts/me/passkeys", Some(&cookie)).await;
        assert_eq!(list.status, StatusCode::OK, "{}", list.body);
        assert_eq!(list.body, json!([]));

        let wrong = app
            .json(
                "POST",
                "/api/v1/accounts/me/passkeys/options",
                json!({"password": "wrong"}),
                Some(&cookie),
            )
            .await;
        assert_eq!(
            wrong.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{}",
            wrong.body
        );
        assert_eq!(
            wrong.body["error"]["message"],
            "Current password is incorrect"
        );

        let res = post(
            &app,
            "/api/v1/accounts/me/passkeys/options",
            json!({"password": "password1"}),
            Some(&cookie),
            &{
                let mut h = headers.clone();
                h.push(("x-mydia-csrf", "1"));
                h
            },
        )
        .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        let options = res.body["publicKey"].clone();
        let challenge_cookie = res.cookie("mydia_webauthn").unwrap();
        let authn = SoftAuthenticator::new().for_user(user_id);
        let payload = authn.attest(&options, "https://mydia.test");

        let res = post(
            &app,
            "/api/v1/accounts/me/passkeys",
            json!({"credential": payload, "name": "Laptop"}),
            Some(&format!("{cookie}; {challenge_cookie}")),
            &{
                let mut h = headers.clone();
                h.push(("x-mydia-csrf", "1"));
                h
            },
        )
        .await;
        assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
        let passkey_id = res.body["id"].as_str().unwrap().to_owned();
        assert_eq!(res.body["name"], "Laptop");
        assert_eq!(res.body["rp_id"], "mydia.test");

        let list = app.get("/api/v1/accounts/me/passkeys", Some(&cookie)).await;
        assert_eq!(list.body.as_array().unwrap().len(), 1);

        let res = app
            .json(
                "PATCH",
                &format!("/api/v1/accounts/me/passkeys/{passkey_id}"),
                json!({"name": "Phone"}),
                Some(&cookie),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        assert_eq!(res.body["name"], "Phone");

        let res = app
            .json(
                "DELETE",
                &format!("/api/v1/accounts/me/passkeys/{passkey_id}"),
                json!({"password": "wrong"}),
                Some(&cookie),
            )
            .await;
        assert_eq!(res.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", res.body);

        let res = app
            .json(
                "DELETE",
                &format!("/api/v1/accounts/me/passkeys/{passkey_id}"),
                json!({"password": "password1"}),
                Some(&cookie),
            )
            .await;
        assert_eq!(res.status, StatusCode::NO_CONTENT);
        let list = app.get("/api/v1/accounts/me/passkeys", Some(&cookie)).await;
        assert_eq!(list.body, json!([]));
    }
}

#[tokio::test]
async fn profile_passkey_endpoints_require_sign_in() {
    let app = App::new(mydia_db::Backend::Sqlite).await;
    let res = app.get("/api/v1/accounts/me/passkeys", None).await;
    assert_eq!(res.status, StatusCode::UNAUTHORIZED);
}
