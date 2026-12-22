//! Custom themes (parse/import/export) and `GET /admin/themes/:slug/export.css`.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use crate::common;

use axum::http::StatusCode;
use common::{App, backends_or_sqlite};
use mydia_accounts::{AccountsError, CustomTheme, export_theme, parse_theme};
use mydia_core::auth::Role;
use serde_json::json;

const THEME_CSS: &str = r#"@plugin "daisyui/theme" {
  name: "Harbor Dusk";
  default: false;
  prefersdark: false;
  color-scheme: dark;
  --color-base-100: #112233;
  --color-base-200: #223344;
  --color-base-300: #334455;
  --color-base-content: #eeeeee;
  --color-primary: #3b82f6;
  --color-primary-content: #ffffff;
  --color-secondary: #a855f7;
  --color-secondary-content: #ffffff;
  --color-accent: #22c55e;
  --color-accent-content: #000000;
  --color-neutral: #334155;
  --color-neutral-content: #ffffff;
  --color-info: #38bdf8;
  --color-info-content: #000000;
  --color-success: #22c55e;
  --color-success-content: #000000;
  --color-warning: #f59e0b;
  --color-warning-content: #000000;
  --color-error: #ef4444;
  --color-error-content: #ffffff;
  --radius-selector: 1rem;
  --radius-field: 0.25rem;
  --radius-box: 0.5rem;
  --size-selector: 0.25rem;
  --size-field: 0.25rem;
  --border: 1px;
  --depth: 1;
  --noise: 0;
}"#;

fn theme_css(label: &str) -> String {
    THEME_CSS.replace("Harbor Dusk", label)
}

#[test]
fn parses_and_exports_the_generator_block() {
    let parsed = parse_theme(THEME_CSS).unwrap();
    assert_eq!(parsed.label, "Harbor Dusk");
    assert_eq!(parsed.slug, "harbor-dusk");
    assert_eq!(parsed.scheme, "dark");
    assert_eq!(parsed.variables.len(), 28);
    assert_eq!(parsed.variables.get("--color-base-100").unwrap(), "#112233");
    assert_eq!(parsed.base, "#112233");
    assert!(parsed.ignored.is_empty());

    let mut theme = CustomTheme {
        id: uuid::Uuid::nil(),
        slug: parsed.slug.clone(),
        label: "Captain's Harbor".to_owned(),
        scheme: parsed.scheme.clone(),
        variables: parsed.variables.clone(),
        base: parsed.base.clone(),
        inserted_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };
    let exported = export_theme(&theme);
    assert!(exported.starts_with("@plugin \"daisyui/theme\" {\n"));
    assert!(exported.contains("  name: \"Captain's Harbor\";\n"));
    assert!(exported.contains("  default: false;\n  prefersdark: false;\n"));
    assert!(exported.contains("  color-scheme: dark;\n"));
    assert!(exported.contains("  --color-base-100: #112233;\n"));
    assert!(exported.ends_with("}\n"));
    let round_trip = parse_theme(&exported).unwrap();
    assert_eq!(round_trip.label, "Captain's Harbor");
    assert_eq!(round_trip.variables, parsed.variables);

    theme.label = "Quoted \"Label\"".to_owned();
    let exported = export_theme(&theme);
    assert!(exported.contains("  name: \"Quoted 'Label'\";\n"));
}

#[test]
fn parse_rejects_bad_input() {
    assert!(parse_theme("nonsense").is_err());
    assert!(parse_theme(&theme_css("!!!")).is_err());
    let missing = THEME_CSS.replace("  --color-primary: #3b82f6;\n", "");
    let errors = parse_theme(&missing).unwrap_err();
    assert!(
        errors.iter().any(|e| e.contains("Missing required colors")),
        "{errors:?}"
    );
    let bad_color = THEME_CSS.replace("#3b82f6", "red");
    let errors = parse_theme(&bad_color).unwrap_err();
    assert!(
        errors.iter().any(|e| e.contains("--color-primary")),
        "{errors:?}"
    );
    let bad_scheme = THEME_CSS.replace("color-scheme: dark", "color-scheme: sepia");
    assert!(parse_theme(&bad_scheme).is_err());
    let too_big = format!("{THEME_CSS}/*{}*/", "x".repeat(70 * 1024));
    assert!(parse_theme(&too_big).unwrap_err()[0].contains("64 KB"));
}

#[tokio::test]
async fn custom_theme_crud_on_every_backend() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let accounts = app.accounts();

        let imported = accounts
            .import_custom_theme(THEME_CSS, false)
            .await
            .unwrap();
        assert_eq!(imported.slug, "harbor-dusk");
        assert_eq!(imported.theme_id(), "custom-harbor-dusk");
        assert_eq!(accounts.list_custom_themes().await.unwrap().len(), 1);
        assert_eq!(
            accounts
                .custom_theme_by_slug("harbor-dusk")
                .await
                .unwrap()
                .unwrap()
                .label,
            "Harbor Dusk"
        );
        assert!(
            accounts
                .custom_theme_by_slug("nope")
                .await
                .unwrap()
                .is_none()
        );

        // A colliding slug needs replace.
        let light = theme_css("harbor-dusk").replace("color-scheme: dark", "color-scheme: light");
        let error = accounts
            .import_custom_theme(&light, false)
            .await
            .unwrap_err();
        assert!(matches!(error, AccountsError::Conflict(_)), "{error:?}");
        let replaced = accounts.import_custom_theme(&light, true).await.unwrap();
        assert_eq!(replaced.slug, "harbor-dusk");
        assert_eq!(replaced.scheme, "light");
        assert_eq!(accounts.list_custom_themes().await.unwrap().len(), 1);

        // Rename keeps the slug and validates the label.
        let renamed = accounts
            .rename_custom_theme(imported.id, "Quay Night")
            .await
            .unwrap();
        assert_eq!(renamed.label, "Quay Night");
        assert_eq!(renamed.slug, "harbor-dusk");
        for bad in [
            "",
            "Ocean; Night",
            "Ocean {Night}",
            "Ocean \\ Night",
            "Ocean\tNight",
        ] {
            let error = accounts
                .rename_custom_theme(imported.id, bad)
                .await
                .unwrap_err();
            assert!(
                matches!(error, AccountsError::Invalid { .. }),
                "{bad}: {error:?}"
            );
        }
        let too_long = "a".repeat(61);
        assert!(
            accounts
                .rename_custom_theme(imported.id, &too_long)
                .await
                .is_err()
        );

        // A deleted row is not found, not a crash.
        accounts.delete_custom_theme(imported.id).await.unwrap();
        assert!(accounts.list_custom_themes().await.unwrap().is_empty());
        assert!(matches!(
            accounts.delete_custom_theme(imported.id).await,
            Err(AccountsError::NotFound)
        ));
        assert!(
            accounts
                .rename_custom_theme(imported.id, "Again")
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn custom_theme_is_valid_for_its_own_preference_slot() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let accounts = app.accounts();
        let user = app.create_user("theme-user", Role::User, "password1").await;
        accounts
            .import_custom_theme(THEME_CSS, false)
            .await
            .unwrap();

        let delta = |key: &str| {
            serde_json::json!({ key: "custom-harbor-dusk" })
                .as_object()
                .unwrap()
                .clone()
        };
        accounts
            .update_preferences(user, delta("dark_theme"))
            .await
            .unwrap();
        let error = accounts
            .update_preferences(user, delta("light_theme"))
            .await
            .unwrap_err();
        assert!(matches!(error, AccountsError::Invalid { .. }), "{error:?}");
        let counts = accounts.theme_selection_counts().await.unwrap();
        assert_eq!(counts.get("custom-harbor-dusk"), Some(&1));
    }
}

#[tokio::test]
async fn theme_export_route_requires_admin_and_serves_css() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        let accounts = app.accounts();
        let theme = accounts
            .import_custom_theme(THEME_CSS, false)
            .await
            .unwrap();

        let admin_id = app.create_user("admin", Role::Admin, "password1").await;
        let admin_cookie = app.session_for("admin", "password1").await;
        let user_id = app.create_user("viewer", Role::User, "password1").await;
        let user_cookie = app.session_for("viewer", "password1").await;

        let res = app
            .get(
                &format!("/admin/themes/{}/export.css", theme.slug),
                Some(&admin_cookie),
            )
            .await;
        assert_eq!(res.status, StatusCode::OK);
        assert_eq!(res.header("content-type"), Some("text/css"));
        assert_eq!(
            res.header("content-disposition"),
            Some("attachment; filename=\"harbor-dusk.css\"")
        );
        let body = res.body.as_str().unwrap();
        assert!(body.contains("name: \"Harbor Dusk\";"), "{body}");
        assert!(body.contains("color-scheme: dark;"), "{body}");
        assert_eq!(body, export_theme(&theme));

        let missing = app
            .get("/admin/themes/nope/export.css", Some(&admin_cookie))
            .await;
        assert_eq!(missing.status, StatusCode::NOT_FOUND);

        let non_admin = app
            .get(
                &format!("/admin/themes/{}/export.css", theme.slug),
                Some(&user_cookie),
            )
            .await;
        assert_eq!(non_admin.status, StatusCode::FOUND);
        assert_eq!(non_admin.location(), "/");

        let anonymous = app
            .get(&format!("/admin/themes/{}/export.css", theme.slug), None)
            .await;
        assert_eq!(anonymous.status, StatusCode::FOUND);
        assert_eq!(anonymous.location(), "/auth/login");

        let _ = (admin_id, user_id);
    }
}

#[tokio::test]
async fn preview_parses_without_storing_and_lists_problems() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        app.create_user("admin", Role::Admin, "password1").await;
        app.create_user("viewer", Role::User, "password1").await;
        let admin = app.session_for("admin", "password1").await;
        let viewer = app.session_for("viewer", "password1").await;
        let preview = |css: String, cookie: String| {
            let app = &app;
            async move {
                app.json(
                    "POST",
                    "/api/v1/accounts/themes/preview",
                    json!({ "css": css }),
                    Some(&cookie),
                )
                .await
            }
        };

        let css = THEME_CSS.replace("  --noise: 0;", "  --noise: 0;\n  --shadow: 1px;");
        let ok = preview(css, admin.clone()).await;
        assert_eq!(ok.status, StatusCode::OK, "{}", ok.body);
        assert_eq!(ok.body["errors"], json!([]));
        let theme = &ok.body["theme"];
        assert_eq!(theme["slug"], "harbor-dusk");
        assert_eq!(theme["scheme"], "dark");
        assert_eq!(theme["variables"]["--color-primary"], "#3b82f6");
        assert_eq!(theme["ignored"], json!(["--shadow"]));
        assert!(
            app.accounts()
                .list_custom_themes()
                .await
                .unwrap()
                .is_empty()
        );

        let bad = preview(
            THEME_CSS
                .replace("#3b82f6", "red")
                .replace("  --color-accent: #22c55e;\n", ""),
            admin,
        )
        .await;
        assert_eq!(bad.status, StatusCode::OK);
        assert_eq!(bad.body["theme"], serde_json::Value::Null);
        assert_eq!(
            bad.body["errors"].as_array().unwrap().len(),
            2,
            "{}",
            bad.body
        );

        let refused = preview(THEME_CSS.to_owned(), viewer).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN);
    }
}

#[tokio::test]
async fn bootstrap_carries_the_css_of_every_custom_theme() {
    for backend in backends_or_sqlite() {
        let app = App::new(backend).await;
        app.accounts()
            .import_custom_theme(THEME_CSS, false)
            .await
            .unwrap();
        let res = app.get("/api/v1/accounts/bootstrap", None).await;
        let themes = res.body["custom_themes"].as_array().unwrap();
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0]["id"], "custom-harbor-dusk");
        assert_eq!(themes[0]["label"], "Harbor Dusk");
        assert_eq!(themes[0]["scheme"], "dark");
        assert_eq!(themes[0]["base"], "#112233");
        let css = themes[0]["css"].as_str().unwrap();
        assert!(
            css.starts_with("color-scheme:dark;--color-base-100:#112233;"),
            "{css}"
        );
        assert!(css.ends_with("--depth:1;--noise:0;"), "{css}");
    }
}

#[test]
fn declarations_drop_values_that_are_not_theme_values() {
    let parsed = parse_theme(THEME_CSS).unwrap();
    let mut theme = CustomTheme {
        id: uuid::Uuid::nil(),
        slug: parsed.slug,
        label: parsed.label,
        scheme: parsed.scheme,
        variables: parsed.variables,
        base: parsed.base,
        inserted_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };
    for value in ["red;}body{display:none", "</style><script>", "url(//x)"] {
        theme
            .variables
            .insert("--color-primary".to_owned(), json!(value));
        let css = theme.declarations().unwrap();
        assert!(!css.contains("--color-primary:"), "{css}");
    }
    theme.slug = "x\"]{}".to_owned();
    assert_eq!(theme.declarations(), None);
}
