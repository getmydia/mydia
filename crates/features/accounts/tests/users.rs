//! The users, preferences and restrictions service (`Accounts`), on every
//! backend.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "test: a setup failure or an unexpected result must fail the test"
)]

use std::sync::Arc;

use chrono::{TimeDelta, TimeZone as _, Utc};
use mydia_accounts::entities::{user_preferences, users};
use mydia_accounts::hooks::{PluginUserData, UserPluginCleanup};
use mydia_accounts::{
    Accounts, AccountsError, AuthType, NewUser, ProfileUpdate, RestrictionsChanged, User, any_user,
};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Db;
use mydia_db::harness::{TestDb, backends, execute_all};
use mydia_events::{Audience, Event as _, EventBus};
use sea_orm::EntityTrait as _;
use sea_orm::sea_query::Expr;
use serde_json::{Map, Value, json};
use uuid::Uuid;

#[derive(Default)]
struct RecordingHook {
    resets: std::sync::Mutex<Vec<Uuid>>,
    prepared: std::sync::Mutex<Vec<Uuid>>,
    swept: std::sync::Mutex<Vec<UserPluginCleanup>>,
}

#[async_trait::async_trait]
impl PluginUserData for RecordingHook {
    async fn reset_shelves(&self, user_id: Uuid) {
        self.resets.lock().unwrap().push(user_id);
    }

    async fn prepare_user_deletion(&self, user_id: Uuid) -> UserPluginCleanup {
        self.prepared.lock().unwrap().push(user_id);
        UserPluginCleanup {
            links: vec![(Uuid::nil(), Uuid::max())],
        }
    }

    async fn sweep_user_cleanup(&self, cleanup: UserPluginCleanup) {
        self.swept.lock().unwrap().push(cleanup);
    }
}

fn service(db: &Db) -> (Accounts, Arc<FixedClock>, EventBus) {
    let clock = Arc::new(FixedClock::new(
        Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap(),
    ));
    let events = EventBus::new(16);
    (
        Accounts::new(db.clone(), clock.clone(), events.clone()),
        clock,
        events,
    )
}

fn new_user(username: &str, role: Role, password: Option<&str>) -> NewUser {
    NewUser {
        username: username.to_owned(),
        email: Some(format!("{username}@example.com")),
        display_name: None,
        role,
        password: password.map(str::to_owned),
    }
}

fn principal(user: &User) -> Principal {
    Principal::new(
        user.id,
        user.role,
        Restrictions::default(),
        None,
        AuthMethod::Session,
    )
}

#[track_caller]
fn assert_invalid(result: Result<impl std::fmt::Debug, AccountsError>, field: &str, message: &str) {
    match result {
        Err(AccountsError::Invalid {
            field: f,
            message: m,
        }) => {
            assert_eq!((f.as_str(), m.as_str()), (field, message));
        }
        other => panic!("expected Invalid {{ {field}, {message} }}, got {other:?}"),
    }
}

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

#[tokio::test]
async fn any_user_answers_before_and_after_the_migrations() {
    for backend in backends() {
        let empty = TestDb::empty(backend).await;
        assert!(
            !any_user(empty.db()).await.unwrap(),
            "{backend:?}: no table"
        );

        let test_db = TestDb::migrated(backend).await;
        assert!(!any_user(test_db.db()).await.unwrap(), "{backend:?}: empty");
        let (accounts, _, _) = service(test_db.db());
        let user = new_user("ann", Role::Guest, Some("password-1"));
        accounts.create_user(user).await.unwrap();
        assert!(any_user(test_db.db()).await.unwrap(), "{backend:?}");
    }
}

#[tokio::test]
async fn create_user_validates_like_elixir() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());

        let user = accounts
            .create_user(new_user("alice", Role::User, Some("password1")))
            .await
            .unwrap();
        assert_eq!(user.username.as_deref(), Some("alice"));
        assert_eq!(user.role, Role::User);
        assert_eq!(user.auth_type, AuthType::Local);

        assert_invalid(
            accounts
                .create_user(new_user("alice", Role::User, Some("password1")))
                .await,
            "username",
            "has already been taken",
        );
        let mut same_email = new_user("alice2", Role::User, None);
        same_email.email = Some("alice@example.com".to_owned());
        assert_invalid(
            accounts.create_user(same_email).await,
            "email",
            "has already been taken",
        );
        // Case-sensitive, like the Elixir unique index.
        accounts
            .create_user(new_user("Alice", Role::User, None))
            .await
            .unwrap();

        let mut bad_email = new_user("bob", Role::User, None);
        bad_email.email = Some("not an email".to_owned());
        assert_invalid(
            accounts.create_user(bad_email).await,
            "email",
            "must be a valid email",
        );
        assert_invalid(
            accounts
                .create_user(new_user("carol", Role::User, Some("short")))
                .await,
            "password",
            "must be at least 8 characters",
        );
        assert_invalid(
            accounts.create_user(new_user("ab", Role::User, None)).await,
            "username",
            "should be at least 3 character(s)",
        );
        assert_invalid(
            accounts
                .create_user(new_user(&"x".repeat(51), Role::User, None))
                .await,
            "username",
            "should be at most 50 character(s)",
        );
        accounts
            .create_user(new_user(&"y".repeat(50), Role::User, None))
            .await
            .unwrap();
        assert_eq!(accounts.user_count().await.unwrap(), 3);
    }
}

#[tokio::test]
async fn accounts_without_an_email_coexist() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let with_email = |username: &str, email: Option<&str>| NewUser {
            email: email.map(str::to_owned),
            ..new_user(username, Role::User, None)
        };

        let ada = accounts.create_user(with_email("ada", None)).await.unwrap();
        assert_eq!(ada.email, None);
        // Emails are unique, so a blank one must not be stored as text.
        for (username, blank) in [("bob", ""), ("cleo", "  ")] {
            let user = accounts
                .create_user(with_email(username, Some(blank)))
                .await
                .unwrap();
            assert_eq!(user.email, None);
        }
        assert_invalid(
            accounts.create_user(with_email("dora", Some("nope"))).await,
            "email",
            "must be a valid email",
        );
    }
}

#[tokio::test]
async fn first_admin_refused_when_users_exist() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let admin = accounts
            .create_first_admin(new_user("root", Role::Guest, Some("password1")))
            .await
            .unwrap();
        assert_eq!(admin.role, Role::Admin, "first admin is always admin");
        let again = accounts
            .create_first_admin(new_user("root2", Role::Admin, Some("password1")))
            .await;
        assert!(
            matches!(&again, Err(AccountsError::Conflict(m)) if m == "setup already completed"),
            "{again:?}"
        );
        assert_eq!(accounts.user_count().await.unwrap(), 1);
    }
}

/// Rounds per backend for the race tests: one round seldom overlaps the two
/// transactions closely enough to expose a missing lock.
const RACE_ROUNDS: usize = 12;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_first_admin_creates_one() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        for round in 0..RACE_ROUNDS {
            users::Entity::delete_many()
                .exec(test_db.db().conn())
                .await
                .unwrap();
            let (one, two) = (accounts.clone(), accounts.clone());
            let (a, b) = tokio::join!(
                tokio::spawn(async move {
                    one.create_first_admin(new_user("one", Role::Admin, Some("password1")))
                        .await
                }),
                tokio::spawn(async move {
                    two.create_first_admin(new_user("two", Role::Admin, Some("password2")))
                        .await
                }),
            );
            let (a, b) = (a.unwrap(), b.unwrap());
            let oks = [a.is_ok(), b.is_ok()].iter().filter(|ok| **ok).count();
            assert_eq!(oks, 1, "{backend:?} round {round}: {a:?} / {b:?}");
            let err = if a.is_err() { a } else { b }.unwrap_err();
            assert!(
                matches!(&err, AccountsError::Conflict(m) if m == "setup already completed"),
                "{err:?}"
            );
            assert_eq!(accounts.user_count().await.unwrap(), 1);
        }
    }
}

#[tokio::test]
async fn blank_setup_password_rejected() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        assert_invalid(
            accounts
                .create_first_admin(new_user("root", Role::Admin, None))
                .await,
            "password",
            "can't be blank",
        );
        assert_invalid(
            accounts
                .create_first_admin(new_user("root", Role::Admin, Some("   ")))
                .await,
            "password",
            "can't be blank",
        );
        assert_eq!(accounts.user_count().await.unwrap(), 0);
    }
}

#[tokio::test]
async fn last_admin_cannot_be_demoted() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let admin = accounts
            .create_first_admin(new_user("root", Role::Admin, Some("password1")))
            .await
            .unwrap();
        let actor = principal(&admin);
        assert_invalid(
            accounts.set_role(&actor, admin.id, Role::User).await,
            "",
            "This is the only admin. Promote another user to admin first.",
        );
        // Promote someone else, then the demotion is allowed.
        let bob = accounts
            .create_user(new_user("bob", Role::User, Some("password1")))
            .await
            .unwrap();
        let bob = accounts
            .set_role(&actor, bob.id, Role::Admin)
            .await
            .unwrap();
        assert_eq!(bob.role, Role::Admin);
        let root = accounts
            .set_role(&actor, admin.id, Role::Readonly)
            .await
            .unwrap();
        assert_eq!(root.role, Role::Readonly);
        // Deleting the last admin is refused too.
        let other = accounts
            .create_user(new_user("carol", Role::Admin, Some("password1")))
            .await
            .unwrap();
        accounts
            .delete_user(&principal(&other), bob.id)
            .await
            .unwrap();
        assert_invalid(
            accounts.delete_user(&principal(&bob), other.id).await,
            "",
            "Failed to delete user",
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_demotions_leave_one_admin() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let a = accounts
            .create_first_admin(new_user("adam", Role::Admin, Some("password1")))
            .await
            .unwrap();
        let b = accounts
            .create_user(new_user("beth", Role::Admin, Some("password1")))
            .await
            .unwrap();
        let (pa, pb) = (principal(&a), principal(&b));
        for round in 0..RACE_ROUNDS {
            users::Entity::update_many()
                .col_expr(users::Column::Role, Expr::value("admin"))
                .exec(test_db.db().conn())
                .await
                .unwrap();
            let (one, two) = (accounts.clone(), accounts.clone());
            let (pa, pb) = (pa.clone(), pb.clone());
            let (r1, r2) = tokio::join!(
                tokio::spawn(async move { one.set_role(&pa, b.id, Role::User).await }),
                tokio::spawn(async move { two.set_role(&pb, a.id, Role::User).await }),
            );
            let (r1, r2) = (r1.unwrap(), r2.unwrap());
            let oks = [r1.is_ok(), r2.is_ok()].iter().filter(|ok| **ok).count();
            assert_eq!(oks, 1, "{backend:?} round {round}: {r1:?} / {r2:?}");
            let admins = accounts.list_users(None, Some(Role::Admin)).await.unwrap();
            assert_eq!(admins.len(), 1, "{admins:?}");
        }
    }
}

#[tokio::test]
async fn cannot_delete_self() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let admin = accounts
            .create_first_admin(new_user("root", Role::Admin, Some("password1")))
            .await
            .unwrap();
        assert_invalid(
            accounts.delete_user(&principal(&admin), admin.id).await,
            "",
            "You cannot delete your own account",
        );
        let bob = accounts
            .create_user(new_user("bob", Role::User, Some("password1")))
            .await
            .unwrap();
        accounts
            .delete_user(&principal(&admin), bob.id)
            .await
            .unwrap();
        assert_eq!(accounts.user_count().await.unwrap(), 1);
        assert!(matches!(
            accounts.delete_user(&principal(&admin), bob.id).await,
            Err(AccountsError::NotFound)
        ));
        // `media_requests.requester_id` is ON DELETE RESTRICT.
        let carol = accounts
            .create_user(new_user("carol", Role::User, None))
            .await
            .unwrap();
        execute_all(
            test_db.db(),
            &[&format!(
                "INSERT INTO media_requests (id, media_type, title, status, requester_id, \
                 inserted_at, updated_at) VALUES ('{}', 'movie', 'T', 'pending', '{}', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                Uuid::new_v4(),
                carol.id
            )],
        )
        .await;
        let refused = accounts.delete_user(&principal(&admin), carol.id).await;
        assert!(
            matches!(&refused, Err(AccountsError::Conflict(m)) if m == "Failed to delete user"),
            "{refused:?}"
        );
        assert_eq!(accounts.user_count().await.unwrap(), 2);
    }
}

#[tokio::test]
async fn change_own_password_checks_current() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let user = accounts
            .create_user(new_user("alice", Role::User, Some("password1")))
            .await
            .unwrap();
        assert_invalid(
            accounts
                .change_own_password(user.id, "wrong-pass", "newpass12", "newpass12")
                .await,
            "",
            "Current password is incorrect",
        );
        assert_invalid(
            accounts
                .change_own_password(user.id, "password1", "newpass12", "newpass13")
                .await,
            "password_confirmation",
            "does not match new password",
        );
        assert_invalid(
            accounts
                .change_own_password(user.id, "password1", "short", "short")
                .await,
            "password",
            "must be at least 8 characters",
        );
        accounts
            .change_own_password(user.id, "password1", "newpass12", "newpass12")
            .await
            .unwrap();
        // The new password is now the current one.
        accounts
            .change_own_password(user.id, "newpass12", "another12", "another12")
            .await
            .unwrap();
        accounts.set_password(user.id, "admin-set-1").await.unwrap();
        accounts
            .change_own_password(user.id, "admin-set-1", "another12", "another12")
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn preferences_defaults_and_merge_keep_unknown_keys() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let user = accounts
            .create_user(new_user("alice", Role::User, None))
            .await
            .unwrap();
        // Without a row, as for an account from before onboarding existed, the
        // first read creates it.
        user_preferences::Entity::delete_many()
            .exec(test_db.db().conn())
            .await
            .unwrap();
        let defaults = map(json!({
            "metadata_language": "en",
            "interface_language": "auto",
            "theme": "system",
            "close_manual_search_after_grab": false,
            "recommendations_expanded": false,
            "discover_hide_owned": false,
            "discover_show_ignored": false,
            "hide_player": false,
            "player_banner_dismissed": false,
            "clock_format": "auto",
            "week_start": "auto",
        }));
        assert!(matches!(
            accounts.preferences(Uuid::new_v4()).await,
            Err(AccountsError::NotFound)
        ));
        assert_eq!(accounts.preferences(user.id).await.unwrap(), defaults);
        // Reading twice does not insert twice.
        assert_eq!(accounts.preferences(user.id).await.unwrap(), defaults);

        let merged = accounts
            .update_preferences(
                user.id,
                map(json!({"theme": "dark", "some_future_key": {"a": 1}, "interface_language": "pt_BR"})),
            )
            .await
            .unwrap();
        assert_eq!(merged["theme"], "dark");
        assert_eq!(merged["interface_language"], "pt_BR");
        assert_eq!(merged["some_future_key"], json!({"a": 1}));
        assert_eq!(merged["week_start"], "auto");
        assert_eq!(accounts.preferences(user.id).await.unwrap(), merged);

        let err = accounts
            .update_preferences(user.id, map(json!({"theme": "neon"})))
            .await;
        assert_invalid(err, "preferences", "invalid value for theme: \"neon\"");
        assert_invalid(
            accounts
                .update_preferences(user.id, map(json!({"hide_player": "true"})))
                .await,
            "preferences",
            "invalid value for hide_player: \"true\"",
        );
        assert_invalid(
            accounts
                .update_preferences(user.id, map(json!({"interface_language": "fr"})))
                .await,
            "preferences",
            "invalid value for interface_language: \"fr\"",
        );
        let missing = Uuid::new_v4();
        assert_invalid(
            accounts
                .update_preferences(
                    user.id,
                    map(json!({"add_movie_library_path_id": missing.to_string()})),
                )
                .await,
            "preferences",
            &format!("unknown add_movie_library_path_id: {missing}"),
        );
        // Blank means "inherit" and is not looked up.
        accounts
            .update_preferences(user.id, map(json!({"add_series_library_path_id": ""})))
            .await
            .unwrap();
        let merged = accounts.preferences(user.id).await.unwrap();
        // A failed update stores nothing.
        assert_eq!(accounts.preferences(user.id).await.unwrap(), merged);
    }
}

#[tokio::test]
async fn new_accounts_start_onboarding() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let admin = accounts
            .create_first_admin(new_user("admin", Role::Admin, Some("password1")))
            .await
            .unwrap();
        let guest = accounts
            .create_user(new_user("guest", Role::Guest, None))
            .await
            .unwrap();
        for id in [admin.id, guest.id] {
            let prefs = accounts.preferences(id).await.unwrap();
            assert_eq!(prefs["onboarding"], "pending");
            // The row still holds the usual defaults.
            assert_eq!(prefs["theme"], "system");
        }
    }
}

#[tokio::test]
async fn new_accounts_start_on_the_first_admins_time_settings() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let admin = accounts
            .create_first_admin(new_user("admin", Role::Admin, Some("password1")))
            .await
            .unwrap();
        accounts
            .update_preferences(
                admin.id,
                map(json!({
                    "time_zone": "Europe/Lisbon",
                    "clock_format": "24",
                    "week_start": "monday",
                    "theme": "dark",
                })),
            )
            .await
            .unwrap();
        let guest = accounts
            .create_user(new_user("guest", Role::Guest, None))
            .await
            .unwrap();
        let prefs = accounts.preferences(guest.id).await.unwrap();
        assert_eq!(prefs["time_zone"], "Europe/Lisbon");
        assert_eq!(prefs["clock_format"], "24");
        assert_eq!(prefs["week_start"], "monday");
        assert_eq!(prefs["theme"], "system", "only the time settings");

        // A copy: the guest's own choice stays when the admin's changes.
        accounts
            .update_preferences(guest.id, map(json!({"clock_format": "12"})))
            .await
            .unwrap();
        accounts
            .update_preferences(
                admin.id,
                map(json!({"clock_format": "auto", "time_zone": null})),
            )
            .await
            .unwrap();
        let prefs = accounts.preferences(guest.id).await.unwrap();
        assert_eq!(prefs["clock_format"], "12");
        assert_eq!(prefs["time_zone"], "Europe/Lisbon");

        // An admin on the server's zone hands down none.
        let later = accounts
            .create_user(new_user("later", Role::User, None))
            .await
            .unwrap();
        let prefs = accounts.preferences(later.id).await.unwrap();
        assert!(!prefs.contains_key("time_zone"), "{prefs:?}");
    }
}

#[tokio::test]
async fn onboarding_is_absent_for_older_accounts() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let user = accounts
            .create_user(new_user("alice", Role::User, None))
            .await
            .unwrap();
        // An account from before the preference existed.
        user_preferences::Entity::delete_many()
            .exec(test_db.db().conn())
            .await
            .unwrap();

        let prefs = accounts.preferences(user.id).await.unwrap();
        assert!(!prefs.contains_key("onboarding"), "{prefs:?}");
        assert!(!prefs.contains_key("setup_checklist_dismissed"));

        assert_invalid(
            accounts
                .update_preferences(user.id, map(json!({"onboarding": "later"})))
                .await,
            "preferences",
            "invalid value for onboarding: \"later\"",
        );
        assert_invalid(
            accounts
                .update_preferences(user.id, map(json!({"setup_checklist_dismissed": "yes"})))
                .await,
            "preferences",
            "invalid value for setup_checklist_dismissed: \"yes\"",
        );
        let merged = accounts
            .update_preferences(
                user.id,
                map(json!({"onboarding": "done", "setup_checklist_dismissed": true})),
            )
            .await
            .unwrap();
        assert_eq!(merged["onboarding"], "done");
        assert_eq!(merged["setup_checklist_dismissed"], true);
    }
}

#[tokio::test]
async fn dismissed_plugin_suggestions_accepts_known_names() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let user = accounts
            .create_user(new_user("alice", Role::Admin, None))
            .await
            .unwrap();
        let prefs = accounts.preferences(user.id).await.unwrap();
        assert!(!prefs.contains_key("dismissed_plugin_suggestions"));

        for (value, shown) in [
            (json!(["other"]), "[\"other\"]"),
            (json!("assistant"), "\"assistant\""),
        ] {
            assert_invalid(
                accounts
                    .update_preferences(
                        user.id,
                        map(json!({"dismissed_plugin_suggestions": value})),
                    )
                    .await,
                "preferences",
                &format!("invalid value for dismissed_plugin_suggestions: {shown}"),
            );
        }
        let both = json!(["assistant", "webhook-notifier"]);
        let merged = accounts
            .update_preferences(user.id, map(json!({"dismissed_plugin_suggestions": both})))
            .await
            .unwrap();
        assert_eq!(merged["dismissed_plugin_suggestions"], both);
    }
}

#[tokio::test]
async fn preferences_reject_bad_time_zone() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let user = accounts
            .create_user(new_user("alice", Role::User, None))
            .await
            .unwrap();
        assert_invalid(
            accounts
                .update_preferences(user.id, map(json!({"time_zone": "Mars/Base"})))
                .await,
            "preferences",
            "invalid value for time_zone: \"Mars/Base\"",
        );
        let merged = accounts
            .update_preferences(user.id, map(json!({"time_zone": "Europe/Lisbon"})))
            .await
            .unwrap();
        assert_eq!(merged["time_zone"], "Europe/Lisbon");
    }
}

#[tokio::test]
async fn preferences_reject_invalid_values_for_every_validated_key() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let user = accounts
            .create_user(new_user("alice", Role::User, None))
            .await
            .unwrap();

        assert_invalid(
            accounts
                .update_preferences(user.id, map(json!({"light_theme": "dracula"})))
                .await,
            "preferences",
            "invalid value for light_theme: \"dracula\"",
        );
        assert_invalid(
            accounts
                .update_preferences(user.id, map(json!({"dark_theme": "nord"})))
                .await,
            "preferences",
            "invalid value for dark_theme: \"nord\"",
        );
        assert_invalid(
            accounts
                .update_preferences(user.id, map(json!({"discover_home_country": "XX"})))
                .await,
            "preferences",
            "invalid value for discover_home_country: \"XX\"",
        );
        assert_invalid(
            accounts
                .update_preferences(
                    user.id,
                    map(json!({
                        "discover_streaming_services": [{"id": 0, "name": "Maplestream"}]
                    })),
                )
                .await,
            "preferences",
            "invalid value for discover_streaming_services: [%{\"id\" => 0, \"name\" => \"Maplestream\"}]",
        );
        assert_invalid(
            accounts
                .update_preferences(
                    user.id,
                    map(json!({"home_widgets": ["library_stats", "library_stats"]})),
                )
                .await,
            "preferences",
            "invalid value for home_widgets: [\"library_stats\", \"library_stats\"]",
        );
        assert_invalid(
            accounts
                .update_preferences(user.id, map(json!({"poster_fields": ["year", "bogus"]})))
                .await,
            "preferences",
            "invalid value for poster_fields: [\"year\", \"bogus\"]",
        );
        assert_invalid(
            accounts
                .update_preferences(user.id, map(json!({"library_listing": {"movies": "junk"}})))
                .await,
            "preferences",
            "invalid value for library_listing: %{\"movies\" => \"junk\"}",
        );
        let missing = Uuid::new_v4();
        assert_invalid(
            accounts
                .update_preferences(
                    user.id,
                    map(json!({"add_quality_profile_id": missing.to_string()})),
                )
                .await,
            "preferences",
            &format!("unknown add_quality_profile_id: {missing}"),
        );
        assert_invalid(
            accounts
                .update_preferences(
                    user.id,
                    map(json!({"add_quality_profile_id": "not-a-uuid"})),
                )
                .await,
            "preferences",
            "unknown add_quality_profile_id: not-a-uuid",
        );

        let profile = Uuid::new_v4();
        execute_all(
            test_db.db(),
            &[&format!(
                "INSERT INTO quality_profiles (id, name, inserted_at, updated_at) \
                 VALUES ('{profile}', 'Any', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
            )],
        )
        .await;
        let merged = accounts
            .update_preferences(
                user.id,
                map(json!({
                    "light_theme": "nord",
                    "dark_theme": "dracula",
                    "discover_home_country": "CA",
                    "discover_streaming_services": [{"id": 8001, "name": "Maplestream"}],
                    "home_widgets": ["library_stats", "trending_movies"],
                    "poster_fields": ["year", "show_status"],
                    "library_listing": {"movies": {"sort": "added_desc"}},
                    "add_quality_profile_id": profile.to_string(),
                })),
            )
            .await
            .unwrap();
        assert_eq!(merged["light_theme"], "nord");
        assert_eq!(merged["discover_home_country"], "CA");
        assert_eq!(merged["add_quality_profile_id"], profile.to_string());

        // A stored reference the admin deleted later does not block an
        // unrelated save.
        execute_all(
            test_db.db(),
            &[&format!(
                "DELETE FROM quality_profiles WHERE id = '{profile}'"
            )],
        )
        .await;
        let merged = accounts
            .update_preferences(user.id, map(json!({"theme": "dark"})))
            .await
            .unwrap();
        assert_eq!(merged["theme"], "dark");
        assert_eq!(merged["add_quality_profile_id"], profile.to_string());
    }
}

#[tokio::test]
async fn add_library_path_preferences_require_a_matching_path_type() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let user = accounts
            .create_user(new_user("alice", Role::User, None))
            .await
            .unwrap();
        let movies = Uuid::new_v4();
        let series = Uuid::new_v4();
        let mixed = Uuid::new_v4();
        let disabled = Uuid::new_v4();
        let rows = [
            format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{movies}', '/media/movies', 'movies', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
            ),
            format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{series}', '/media/series', 'series', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
            ),
            format!(
                "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
                 VALUES ('{mixed}', '/media/mixed', 'mixed', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
            ),
            format!(
                "INSERT INTO library_paths (id, path, type, disabled, inserted_at, updated_at) \
                 VALUES ('{disabled}', '/media/disabled', 'movies', TRUE, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')"
            ),
        ];
        execute_all(
            test_db.db(),
            &rows.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .await;

        // A movie preference rejects a series-only path and vice versa.
        assert_invalid(
            accounts
                .update_preferences(
                    user.id,
                    map(json!({"add_movie_library_path_id": series.to_string()})),
                )
                .await,
            "preferences",
            &format!("unknown add_movie_library_path_id: {series}"),
        );
        assert_invalid(
            accounts
                .update_preferences(
                    user.id,
                    map(json!({"add_series_library_path_id": movies.to_string()})),
                )
                .await,
            "preferences",
            &format!("unknown add_series_library_path_id: {movies}"),
        );
        assert_invalid(
            accounts
                .update_preferences(
                    user.id,
                    map(json!({"add_movie_library_path_id": disabled.to_string()})),
                )
                .await,
            "preferences",
            &format!("unknown add_movie_library_path_id: {disabled}"),
        );

        // Matching types and a mixed library are accepted.
        let merged = accounts
            .update_preferences(
                user.id,
                map(json!({
                    "add_movie_library_path_id": movies.to_string(),
                    "add_series_library_path_id": series.to_string(),
                })),
            )
            .await
            .unwrap();
        assert_eq!(merged["add_movie_library_path_id"], movies.to_string());
        assert_eq!(merged["add_series_library_path_id"], series.to_string());
        let merged = accounts
            .update_preferences(
                user.id,
                map(json!({
                    "add_movie_library_path_id": mixed.to_string(),
                    "add_series_library_path_id": mixed.to_string(),
                })),
            )
            .await
            .unwrap();
        assert_eq!(merged["add_movie_library_path_id"], mixed.to_string());
        assert_eq!(merged["add_series_library_path_id"], mixed.to_string());

        // Values already stored are not re-checked by an unrelated save.
        execute_all(
            test_db.db(),
            &[&format!("DELETE FROM library_paths WHERE id = '{mixed}'")],
        )
        .await;
        let merged = accounts
            .update_preferences(user.id, map(json!({"theme": "dark"})))
            .await
            .unwrap();
        assert_eq!(merged["theme"], "dark");
        assert_eq!(merged["add_movie_library_path_id"], mixed.to_string());
    }
}

#[tokio::test]
async fn restrictions_rejected_for_admin_and_bad_age() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, events) = service(test_db.db());
        let admin = accounts
            .create_first_admin(new_user("root", Role::Admin, Some("password1")))
            .await
            .unwrap();
        let user = accounts
            .create_user(new_user("kid", Role::User, None))
            .await
            .unwrap();
        let mut rx = events.subscribe::<RestrictionsChanged>();
        let mut all = events.subscribe_all();

        assert_invalid(
            accounts
                .set_restrictions(admin.id, vec!["movie".to_owned()], Some(12))
                .await,
            "",
            "Admins always have full access",
        );
        assert_invalid(
            accounts.set_restrictions(user.id, vec![], Some(13)).await,
            "max_content_age",
            "must be one of the offered age limits",
        );
        // Admins are refused before validation (Elixir order).
        assert_invalid(
            accounts
                .set_restrictions(admin.id, vec!["porn".to_owned()], Some(13))
                .await,
            "",
            "Admins always have full access",
        );
        assert_invalid(
            accounts
                .set_restrictions(user.id, vec!["porn".to_owned(), "movie".to_owned()], None)
                .await,
            "allowed_categories",
            "contains unknown categories: porn",
        );
        assert_eq!(
            accounts.restrictions(user.id).await.unwrap(),
            Restrictions::default()
        );
        assert!(rx.try_recv().is_err(), "no event for a refused change");

        let set = accounts
            .set_restrictions(
                user.id,
                vec!["movie".to_owned(), "tv_show".to_owned()],
                Some(12),
            )
            .await
            .unwrap();
        let expected = Restrictions::new(
            Some(vec!["movie".to_owned(), "tv_show".to_owned()]),
            Some(12),
        );
        assert_eq!(set, expected);
        assert_eq!(accounts.restrictions(user.id).await.unwrap(), expected);
        assert_eq!(rx.recv().await.unwrap().user_id, user.id);
        let envelope = all.recv().await.unwrap();
        assert_eq!(envelope.topic, "accounts.restrictions_changed");
        assert_eq!(envelope.topic, RestrictionsChanged::TOPIC);
        assert_eq!(
            envelope.audience,
            Audience::UserOrMinRole(user.id, Role::Admin)
        );

        // Replacing keeps one row.
        accounts
            .set_restrictions(user.id, vec![], Some(0))
            .await
            .unwrap();
        assert_eq!(
            accounts.restrictions(user.id).await.unwrap(),
            Restrictions::new(None, Some(0))
        );
        assert_eq!(rx.recv().await.unwrap().user_id, user.id);

        accounts.clear_restrictions(user.id).await.unwrap();
        assert_eq!(
            accounts.restrictions(user.id).await.unwrap(),
            Restrictions::default()
        );
        assert_eq!(rx.recv().await.unwrap().user_id, user.id);
    }
}

#[tokio::test]
async fn restore_admin_promotes_oldest_password_user() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, clock, _) = service(test_db.db());
        // No users at all: nothing to do.
        assert_eq!(accounts.restore_admin().await.unwrap(), None);

        accounts
            .create_user(new_user("sso", Role::User, None))
            .await
            .unwrap();
        clock.advance(TimeDelta::seconds(10));
        let oldest_local = accounts
            .create_user(new_user("first", Role::Readonly, Some("password1")))
            .await
            .unwrap();
        clock.advance(TimeDelta::seconds(10));
        accounts
            .create_user(new_user("second", Role::User, Some("password1")))
            .await
            .unwrap();

        assert_eq!(
            accounts.restore_admin().await.unwrap(),
            Some(oldest_local.id)
        );
        let admins = accounts.list_users(None, Some(Role::Admin)).await.unwrap();
        assert_eq!(admins.len(), 1);
        assert_eq!(admins[0].id, oldest_local.id);
        // An admin exists now: no-op.
        assert_eq!(accounts.restore_admin().await.unwrap(), None);
    }
}

#[tokio::test]
async fn list_users_searches_and_summarises() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, clock, _) = service(test_db.db());
        let admin = accounts
            .create_first_admin(new_user("zed", Role::Admin, Some("password1")))
            .await
            .unwrap();
        let mut amy = new_user("amy", Role::User, None);
        amy.display_name = Some("Amy Pond".to_owned());
        let amy = accounts.create_user(amy).await.unwrap();
        accounts
            .create_user(new_user("bob", Role::Readonly, Some("password1")))
            .await
            .unwrap();

        let all = accounts.list_users(None, None).await.unwrap();
        let names: Vec<_> = all.iter().map(|u| u.username.clone().unwrap()).collect();
        assert_eq!(names, ["amy", "bob", "zed"]);
        let found = accounts.list_users(Some("POND"), None).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, amy.id);
        let by_email = accounts.list_users(Some("Bob@Exa"), None).await.unwrap();
        assert_eq!(by_email.len(), 1);
        // LIKE wildcards in the query are literal.
        assert!(
            accounts
                .list_users(Some("%"), None)
                .await
                .unwrap()
                .is_empty()
        );
        let readonly = accounts
            .list_users(None, Some(Role::Readonly))
            .await
            .unwrap();
        assert_eq!(readonly.len(), 1);

        assert!(all.iter().all(|u| !u.has_totp && u.passkey_count == 0));
        let zed = all.iter().find(|u| u.id == admin.id).unwrap();
        assert_eq!(zed.auth_type, AuthType::Local);
        assert_eq!(zed.last_login_at, None);

        clock.advance(TimeDelta::seconds(30));
        accounts.record_login(admin.id).await.unwrap();
        let zed = accounts
            .list_users(Some("zed"), None)
            .await
            .unwrap()
            .remove(0);
        assert_eq!(zed.last_login_at, Some(clock_now(&clock)));
        accounts.reset_second_factors(admin.id).await.unwrap();
    }
}

fn clock_now(clock: &FixedClock) -> chrono::DateTime<Utc> {
    use mydia_core::clock::Clock as _;
    clock.now()
}

#[tokio::test]
async fn update_profile_validates_like_elixir() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let (accounts, _, _) = service(test_db.db());
        let user = accounts
            .create_user(new_user("alice", Role::User, None))
            .await
            .unwrap();
        let updated = accounts
            .update_profile(
                user.id,
                ProfileUpdate {
                    display_name: Some("Alice".to_owned()),
                    avatar_url: Some("  https://example.com/a.png ".to_owned()),
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.display_name.as_deref(), Some("Alice"));
        assert_eq!(
            updated.avatar_url.as_deref(),
            Some("https://example.com/a.png")
        );
        let cleared = accounts
            .update_profile(
                user.id,
                ProfileUpdate {
                    display_name: Some("Alice".to_owned()),
                    avatar_url: Some("   ".to_owned()),
                },
            )
            .await
            .unwrap();
        assert_eq!(cleared.avatar_url, None);
        assert_invalid(
            accounts
                .update_profile(
                    user.id,
                    ProfileUpdate {
                        display_name: None,
                        avatar_url: Some("javascript:alert(1)".to_owned()),
                    },
                )
                .await,
            "avatar_url",
            "must be a valid URL or local avatar path",
        );
        assert_invalid(
            accounts
                .update_profile(
                    user.id,
                    ProfileUpdate {
                        display_name: Some("x".repeat(101)),
                        avatar_url: None,
                    },
                )
                .await,
            "display_name",
            "should be at most 100 character(s)",
        );
    }
}

#[tokio::test]
async fn plugin_user_data_hook_follows_restriction_changes_and_user_deletion() {
    for backend in backends() {
        let test_db = TestDb::migrated(backend).await;
        let clock = Arc::new(FixedClock::new(
            Utc.with_ymd_and_hms(2026, 3, 1, 12, 0, 0).unwrap(),
        ));
        let events = EventBus::new(16);
        let hook = Arc::new(RecordingHook::default());
        let accounts =
            Accounts::new(test_db.db().clone(), clock, events).with_plugin_user_data(hook.clone());

        let admin = accounts
            .create_first_admin(new_user("root", Role::Admin, Some("password1")))
            .await
            .unwrap();
        let user = accounts
            .create_user(new_user("viewer", Role::User, None))
            .await
            .unwrap();

        // A refused restriction change resets nothing.
        accounts
            .set_restrictions(admin.id, vec!["movie".to_owned()], Some(12))
            .await
            .unwrap_err();
        assert!(hook.resets.lock().unwrap().is_empty());

        accounts
            .set_restrictions(user.id, vec!["movie".to_owned()], Some(12))
            .await
            .unwrap();
        assert_eq!(*hook.resets.lock().unwrap(), vec![user.id]);
        accounts.clear_restrictions(user.id).await.unwrap();
        assert_eq!(*hook.resets.lock().unwrap(), vec![user.id, user.id]);
        // Clearing again when no restriction exists is a no-op.
        accounts.clear_restrictions(user.id).await.unwrap();
        assert_eq!(*hook.resets.lock().unwrap(), vec![user.id, user.id]);

        let actor = principal(&admin);
        accounts.delete_user(&actor, user.id).await.unwrap();
        assert_eq!(*hook.prepared.lock().unwrap(), vec![user.id]);
        {
            let swept = hook.swept.lock().unwrap();
            assert_eq!(swept.len(), 1);
            assert_eq!(swept[0].links, vec![(Uuid::nil(), Uuid::max())]);
        }

        // A delete refused by a foreign key prepares cleanup but never sweeps.
        let carol = accounts
            .create_user(new_user("carol", Role::User, None))
            .await
            .unwrap();
        execute_all(
            test_db.db(),
            &[&format!(
                "INSERT INTO media_requests (id, media_type, title, status, requester_id, \
                 inserted_at, updated_at) VALUES ('{}', 'movie', 'T', 'pending', '{}', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
                Uuid::new_v4(),
                carol.id
            )],
        )
        .await;
        let refused = accounts.delete_user(&actor, carol.id).await;
        assert!(matches!(refused, Err(AccountsError::Conflict(_))));
        assert_eq!(hook.swept.lock().unwrap().len(), 1);
        assert_eq!(hook.prepared.lock().unwrap().last(), Some(&carol.id));
    }
}
