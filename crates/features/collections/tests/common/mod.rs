//! Shared setup for the collections service tests: an app state with the
//! slice's hooks registered and a fixed clock, and fixture rows in other
//! slices' tables (users, media items) written with raw SQL in Elixir's
//! encodings.
#![allow(
    dead_code,
    clippy::unwrap_used,
    reason = "test support: not every test uses every helper; setup failures must fail the test"
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use chrono::{DateTime, TimeZone as _, Utc};
use mydia_collections::manage::CollectionAttrs;
use mydia_collections::{Collections, CollectionsFeature};
use mydia_config::{ConfigHandle, LoadOptions, SettingsRegistry, load};
use mydia_core::auth::{AuthMethod, Principal, Restrictions, Role};
use mydia_core::clock::FixedClock;
use mydia_db::Backend;
use mydia_db::harness::{TestDb, execute_all};
use mydia_events::EventBus;
use mydia_http::services::ServicesBuilder;
use mydia_http::{AppState, Feature as _, ProvideCtx};
use mydia_library::Library;
use serde_json::Value;
use uuid::Uuid;

/// The fixed clock's instant.
pub fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 12, 0, 0).unwrap()
}

/// Items are inserted a day before [`now`] unless a test says otherwise.
pub const ADDED: &str = "2026-11-30T12:00:00Z";

pub fn principal(role: Role, restrictions: Restrictions) -> Principal {
    Principal::new(
        Uuid::new_v4(),
        role,
        restrictions,
        None,
        AuthMethod::Session,
    )
}

pub fn user() -> Principal {
    principal(Role::User, Restrictions::default())
}

pub fn admin() -> Principal {
    principal(Role::Admin, Restrictions::default())
}

/// A user limited to `categories`.
pub fn restricted(categories: &[&str]) -> Principal {
    let cats = categories.iter().map(|s| (*s).to_owned()).collect();
    principal(Role::User, Restrictions::new(Some(cats), None))
}

/// A media item to insert.
#[derive(Debug, Clone)]
pub struct Item {
    pub kind: &'static str,
    pub title: String,
    pub year: Option<i32>,
    pub category: Option<String>,
    pub monitored: Option<bool>,
    pub metadata: Option<Value>,
    pub poster_override: Option<String>,
    pub inserted_at: String,
}

impl Item {
    fn new(kind: &'static str, title: &str, category: &str) -> Item {
        Item {
            kind,
            title: title.to_owned(),
            year: None,
            category: Some(category.to_owned()),
            monitored: Some(true),
            metadata: None,
            poster_override: None,
            inserted_at: ADDED.to_owned(),
        }
    }

    #[must_use]
    pub fn year(mut self, year: i32) -> Item {
        self.year = Some(year);
        self
    }

    #[must_use]
    pub fn category(mut self, category: &str) -> Item {
        self.category = Some(category.to_owned());
        self
    }

    #[must_use]
    pub fn monitored(mut self, monitored: bool) -> Item {
        self.monitored = Some(monitored);
        self
    }

    #[must_use]
    pub fn meta(mut self, metadata: Value) -> Item {
        self.metadata = Some(metadata);
        self
    }

    #[must_use]
    pub fn poster_override(mut self, path: &str) -> Item {
        self.poster_override = Some(path.to_owned());
        self
    }

    #[must_use]
    pub fn inserted(mut self, at: &str) -> Item {
        at.clone_into(&mut self.inserted_at);
        self
    }
}

/// A movie, category `movie`.
pub fn movie(title: &str) -> Item {
    Item::new("movie", title, "movie")
}

/// A show, category `tv_show`.
pub fn show(title: &str) -> Item {
    Item::new("tv_show", title, "tv_show")
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn opt<T: ToString>(v: Option<T>, f: impl Fn(String) -> String) -> String {
    v.map_or_else(|| "NULL".to_owned(), |v| f(v.to_string()))
}

pub struct Env {
    pub db: TestDb,
    pub state: AppState,
    pub clock: Arc<FixedClock>,
}

impl Env {
    /// Registers the slice's hooks in `Services`, as boot does, with the
    /// clock fixed at [`now`].
    pub async fn new(backend: Backend) -> Env {
        let db = TestDb::migrated(backend).await;
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent/mydia-config.yml"),
            env: HashMap::new(),
        };
        let config = ConfigHandle::new(load(&opts, db.db()).await.unwrap(), opts);
        let events = EventBus::new(4);
        let fixed = Arc::new(FixedClock::new(now()));
        let clock: Arc<dyn mydia_core::clock::Clock> = fixed.clone();
        let mut services = ServicesBuilder::default();
        CollectionsFeature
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
            settings: Arc::new(SettingsRegistry::new(vec![]).unwrap()),
        };
        Env {
            db,
            state,
            clock: fixed,
        }
    }

    pub async fn sql(&self, statements: &[String]) {
        let refs: Vec<&str> = statements.iter().map(String::as_str).collect();
        execute_all(self.db.db(), &refs).await;
    }

    /// The principal's `users` row.
    pub async fn add_user(&self, p: &Principal) {
        let role = if p.is_admin() { "admin" } else { "user" };
        self.sql(&[format!(
            "INSERT INTO users (id, role, inserted_at, updated_at) \
             VALUES ('{}', '{role}', '{ADDED}', '{ADDED}')",
            p.user_id
        )])
        .await;
    }

    /// A signed-up user.
    pub async fn user(&self) -> Principal {
        let p = user();
        self.add_user(&p).await;
        p
    }

    /// A signed-up admin.
    pub async fn admin(&self) -> Principal {
        let p = admin();
        self.add_user(&p).await;
        p
    }

    /// A signed-up user limited to `categories`.
    pub async fn restricted(&self, categories: &[&str]) -> Principal {
        let p = restricted(categories);
        self.add_user(&p).await;
        p
    }

    pub async fn item(&self, item: Item) -> Uuid {
        let id = Uuid::new_v4();
        let monitored = opt(item.monitored, |b| b.to_uppercase());
        let metadata = opt(item.metadata.as_ref(), |m| quote(&m));
        self.sql(&[format!(
            "INSERT INTO media_items (id, type, title, year, category, monitored, metadata, \
             poster_override, inserted_at, updated_at) \
             VALUES ('{id}', '{}', {}, {}, {}, {monitored}, {metadata}, {}, '{}', '{}')",
            item.kind,
            quote(&item.title),
            opt(item.year, |y| y),
            opt(item.category.as_deref(), |c| quote(&c)),
            opt(item.poster_override.as_deref(), |p| quote(&p)),
            item.inserted_at,
            item.inserted_at,
        )])
        .await;
        id
    }

    /// Overwrites a collection's stored rules, bypassing the changeset.
    pub async fn set_rules(&self, collection: Uuid, rules: &str) {
        self.sql(&[format!(
            "UPDATE collections SET smart_rules = {} WHERE id = '{collection}'",
            quote(rules)
        )])
        .await;
    }

    pub fn service(&self) -> Collections {
        Collections::from_state(&self.state)
    }

    /// The library with every hook registered (the section exclusions).
    pub fn library(&self) -> Library {
        Library::from_state(&self.state)
    }
}

/// `%{name: name, type: "manual", visibility: "private"}`.
pub fn manual(name: &str) -> CollectionAttrs {
    CollectionAttrs {
        name: Some(name.to_owned()),
        kind: Some("manual".to_owned()),
        visibility: Some("private".to_owned()),
        ..CollectionAttrs::default()
    }
}

/// A private smart collection with `rules`.
pub fn smart(name: &str, rules: &Value) -> CollectionAttrs {
    CollectionAttrs {
        name: Some(name.to_owned()),
        kind: Some("smart".to_owned()),
        visibility: Some("private".to_owned()),
        smart_rules: Some(Some(rules.to_string())),
        ..CollectionAttrs::default()
    }
}

/// Sorted, for comparing id sets.
pub fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort();
    ids
}
