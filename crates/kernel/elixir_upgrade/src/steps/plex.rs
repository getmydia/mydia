//! Moves every Plex server that mydia itself handled into an instance of the
//! bundled `plex` plugin.
//!
//! What the plugin reads is written here: the account links and the store keys
//! of `plugins/plex/src/store.rs`. An account link it cannot read would sign
//! the user out.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use mydia_db::DbError;
use mydia_db::types::{NaiveSeconds, UtcSeconds};
use regex::Regex;
use sea_orm::sea_query::{Expr, OnConflict};
use sea_orm::{ConnectionTrait as _, DbErr, QueryResult, TryGetable};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::{StepCtx, insert};
use crate::StepError;

const SLUG: &str = "plex";

/// Entries per `INSERT`, as Elixir sent them.
const STORE_PAGE: usize = 500;

/// A server, its settings and its account links. No `Debug`: it holds tokens.
struct Server {
    id: String,
    name: String,
    enabled: bool,
    url: Option<String>,
    /// The owner's.
    token: Option<String>,
    /// The one for requests to the server itself, `server_access_token`.
    access_token: Option<String>,
    machine_identifier: Option<String>,
    settings: Map<String, Value>,
    /// The addresses plex.tv advertised.
    addresses: Vec<String>,
    links: Vec<Link>,
}

/// A user's account on a server.
struct Link {
    /// The id its account link gets.
    new_id: String,
    user_id: String,
    remote_id: Option<String>,
    remote_name: Option<String>,
    token: Option<String>,
    enabled: bool,
}

/// What a user and the server last agreed on for an item.
struct State {
    user_id: String,
    /// `None` when no mapping says which Plex item it is.
    rating_key: Option<String>,
    watched: bool,
    position: Option<i64>,
    synced_at: UtcSeconds,
    remote_last_watched_at: Option<UtcSeconds>,
}

/// A row with a value of the wrong type. Elixir raised on it.
struct Unreadable {
    table: &'static str,
    id: String,
    error: DbErr,
}

impl Unreadable {
    fn warn(&self, consequence: &'static str) {
        let Self { table, id, error } = self;
        tracing::warn!(table, id, %error, "{consequence}");
    }
}

/// A row with its id, which is its first column as text.
struct Record<'a> {
    table: &'static str,
    id: String,
    row: &'a QueryResult,
}

impl<'a> Record<'a> {
    fn new(table: &'static str, row: &'a QueryResult) -> Result<Self, StepError> {
        let id = row.try_get_by_index(0).map_err(DbError::Query)?;
        Ok(Self { table, id, row })
    }

    fn get<T: TryGetable>(&self, column: &str) -> Result<T, Unreadable> {
        self.row
            .try_get("", column)
            .map_err(|error| self.unreadable(error))
    }

    fn unreadable(&self, error: DbErr) -> Unreadable {
        Unreadable {
            table: self.table,
            id: self.id.clone(),
            error,
        }
    }
}

pub(super) async fn migrate_plex_to_plugin(ctx: &StepCtx<'_>) -> Result<(), StepError> {
    let sql = "SELECT CAST(id AS TEXT), name, enabled, url, token, server_access_token, \
               machine_identifier, connection_settings, connections \
               FROM media_server_configs WHERE type = 'plex'";
    let rows = ctx.txn.query_all_raw(ctx.statement(sql, [])).await?;
    if rows.is_empty() {
        return Ok(());
    }
    let plugin_id = ensure_plugin(ctx).await?;
    for row in &rows {
        let record = Record::new("media_server_configs", row)?;
        match read_server(&record) {
            Ok(server) => {
                let links = read_links(ctx, &record.id).await?;
                migrate_server(ctx, &Server { links, ..server }, &plugin_id).await?;
            }
            Err(unreadable) => unreadable
                .warn("Left a Plex server where nothing uses it: set the Plex server up again"),
        }
    }
    Ok(())
}

/// The plugin's row. One that exists stays as it is, turned off or not; the
/// server completes it when it starts.
async fn ensure_plugin(ctx: &StepCtx<'_>) -> Result<String, StepError> {
    let sql = "SELECT CAST(id AS TEXT) FROM plugin_configs WHERE slug = $1";
    let existing = ctx.txn.query_one_raw(ctx.statement(sql, [SLUG.into()]));
    if let Some(row) = existing.await? {
        return Ok(row.try_get_by_index(0).map_err(DbError::Query)?);
    }
    let id = Uuid::new_v4().to_string();
    let now = NaiveSeconds::new(ctx.now.naive_utc());
    let columns = [
        "id",
        "slug",
        "name",
        "enabled",
        "settings",
        "granted_capabilities",
        "source_url",
        "inserted_at",
        "updated_at",
    ];
    let row = [
        ctx.id(&id),
        SLUG.into(),
        "Plex".into(),
        true.into(),
        r#"{"delivery":"durable"}"#.into(),
        "{}".into(),
        "bundled".into(),
        now.into(),
        now.into(),
    ];
    let insert = insert("plugin_configs", columns, [row])?;
    ctx.txn.execute(&insert).await?;
    Ok(id)
}

/// The links of a server, except those that cannot be read: one of them must
/// not keep the server and the other users' links from moving.
async fn read_links(ctx: &StepCtx<'_>, server_id: &str) -> Result<Vec<Link>, StepError> {
    let sql = format!(
        "SELECT CAST(id AS TEXT), CAST(user_id AS TEXT) AS user_id, remote_user_id, \
         remote_username, access_token, enabled \
         FROM media_server_user_links WHERE media_server_config_id = {}",
        ctx.id_parameter("$1")
    );
    let rows = ctx.statement(&sql, [server_id.into()]);
    let mut links = Vec::new();
    for row in &ctx.txn.query_all_raw(rows).await? {
        match read_link(&Record::new("media_server_user_links", row)?) {
            Ok(link) => links.push(link),
            Err(unreadable) => {
                unreadable.warn("Dropped a Plex account link: link this user's account again");
            }
        }
    }
    Ok(links)
}

fn read_link(record: &Record<'_>) -> Result<Link, Unreadable> {
    Ok(Link {
        new_id: Uuid::new_v4().to_string(),
        user_id: record.get("user_id")?,
        remote_id: record.get("remote_user_id")?,
        remote_name: record.get("remote_username")?,
        token: record.get("access_token")?,
        enabled: record.get("enabled")?,
    })
}

/// A server without its links.
fn read_server(record: &Record<'_>) -> Result<Server, Unreadable> {
    let settings = match json_column(record, "connection_settings") {
        Some(Value::Object(settings)) => settings,
        _ => Map::new(),
    };
    let addresses = match json_column(record, "connections") {
        Some(Value::Array(connections)) => connections
            .iter()
            .filter_map(|connection| connection.get("uri")?.as_str())
            .filter(|uri| !uri.is_empty())
            .map(|uri| uri.trim().to_owned())
            .collect(),
        _ => Vec::new(),
    };
    Ok(Server {
        id: record.id.clone(),
        name: record.get("name")?,
        url: present(record.get("url")?),
        token: present(record.get("token")?),
        access_token: present(record.get("server_access_token")?),
        machine_identifier: present(record.get("machine_identifier")?),
        settings,
        addresses,
        links: Vec::new(),
        enabled: is_enabled(record),
    })
}

/// On unless it says off. A server left behind because of this value would make
/// reading the list of media servers fail, so it moves, turned off.
fn is_enabled(record: &Record<'_>) -> bool {
    match record.get::<Option<bool>>("enabled") {
        Ok(enabled) => enabled != Some(false),
        Err(unreadable) => {
            unreadable.warn("Moved a Plex server turned off: cannot read whether it was on");
            false
        }
    }
}

/// `None` for what cannot be read, as in Elixir.
fn json_column(record: &Record<'_>, column: &str) -> Option<Value> {
    let text: Option<String> = record.get(column).ok()?;
    serde_json::from_str(&text?).ok()
}

/// Trimmed, and `None` when nothing is left.
fn present(text: Option<String>) -> Option<String> {
    let text = text?.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

async fn migrate_server(
    ctx: &StepCtx<'_>,
    server: &Server,
    plugin_id: &str,
) -> Result<(), StepError> {
    let instance_id = Uuid::new_v4().to_string();
    insert_instance(ctx, server, &instance_id, plugin_id).await?;
    insert_credentials(ctx, server, &instance_id).await?;
    insert_user_links(ctx, server, &instance_id).await?;

    let (states, unreadable) = read_states(ctx, server).await?;
    let mut entries = Vec::new();
    entries.extend(server_info(server));
    entries.extend(uses_owner(server));
    entries.extend(item_states(server, &states));
    entries.extend(pull_cursors(server, &states));
    insert_entries(ctx, &entries, &instance_id, plugin_id).await?;

    move_sync_runs(ctx, server, &instance_id).await?;
    delete_native(ctx, server, &unreadable).await
}

async fn insert_instance(
    ctx: &StepCtx<'_>,
    server: &Server,
    instance_id: &str,
    plugin_id: &str,
) -> Result<(), StepError> {
    let accounts: Vec<Value> = server
        .links
        .iter()
        .filter_map(|link| {
            let id = link.remote_id.as_ref()?;
            Some(json!({"id": id, "name": link.remote_name, "admin": false}))
        })
        .collect();
    let columns = [
        "id",
        "plugin_config_id",
        "plugin_slug",
        "name",
        "enabled",
        "settings",
        "approved_endpoints",
        "remote_accounts",
        "schedule_failures",
        "inserted_at",
        "updated_at",
    ];
    let row = [
        ctx.id(instance_id),
        ctx.id(plugin_id),
        SLUG.into(),
        server.name.as_str().into(),
        server.enabled.into(),
        instance_settings(server).to_string().into(),
        Value::from(endpoints(server)).to_string().into(),
        Value::from(accounts).to_string().into(),
        0.into(),
        ctx.now_micros(),
        ctx.now_micros(),
    ];
    let insert = insert("plugin_instances", columns, [row])?;
    ctx.txn.execute(&insert).await?;
    Ok(())
}

fn instance_settings(server: &Server) -> Value {
    let is_on = server
        .settings
        .get("sync_watched")
        .is_some_and(|value| value == true || value == "true");
    let direction = server.settings.get("sync_watched_direction");
    let direction = direction
        .and_then(Value::as_str)
        .filter(|direction| matches!(*direction, "import" | "export"))
        .unwrap_or("bidirectional");
    let mut settings = json!({
        "sync_watched": if is_on { "on" } else { "off" },
        "sync_watched_direction": direction,
    });
    if let Some(url) = &server.url {
        settings["url"] = url.as_str().into();
    }
    settings
}

/// Where the plugin may connect to: the server's URL and its advertised
/// addresses.
fn endpoints(server: &Server) -> Vec<Value> {
    let mut endpoints = Vec::new();
    for uri in server.url.iter().chain(&server.addresses) {
        if let Some(endpoint) = endpoint(uri)
            && !endpoints.contains(&endpoint)
        {
            endpoints.push(endpoint);
        }
    }
    endpoints
}

#[expect(
    clippy::expect_used,
    reason = "a constant pattern, which the tests compile"
)]
static URI: LazyLock<Regex> = LazyLock::new(|| {
    // The two patterns of Elixir's `URI.parse/1`, as far as they matter here.
    Regex::new(r"^([hH][tT][tT][pP][sS]?)://([^/?#]*)").expect("a valid pattern")
});
#[expect(
    clippy::expect_used,
    reason = "a constant pattern, which the tests compile"
)]
static AUTHORITY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:.*@)?(\[[a-zA-Z0-9:.]*\]|[^:]*)(?::([0-9]*))?").expect("a valid pattern")
});

/// Scheme, host and port of an HTTP address, read as leniently as Elixir did.
fn endpoint(uri: &str) -> Option<Value> {
    let uri = URI.captures(uri)?;
    let scheme = uri[1].to_ascii_lowercase();
    let authority = AUTHORITY.captures(uri.get(2)?.as_str())?;
    let host = authority[1].trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return None;
    }
    let port: u64 = match authority.get(2).map_or("", |port| port.as_str()) {
        "" if scheme == "https" => 443,
        "" => 80,
        port => port.parse().ok()?,
    };
    Some(json!({"scheme": scheme, "host": host.to_lowercase(), "port": port}))
}

const LINK_COLUMNS: [&str; 13] = [
    "id",
    "instance_id",
    "plugin_slug",
    "user_id",
    "role",
    "source",
    "status",
    "access_token",
    "external_user_id",
    "external_username",
    "meta",
    "inserted_at",
    "updated_at",
];

/// Skips one that is taken: an account has one link in an instance.
async fn insert_link(ctx: &StepCtx<'_>, row: [Expr; 13]) -> Result<(), StepError> {
    let mut insert = insert("plugin_account_links", LINK_COLUMNS, [row])?;
    insert.on_conflict(OnConflict::new().do_nothing().to_owned());
    ctx.txn.execute(&insert).await?;
    Ok(())
}

/// The plex.tv account's token, and the server's own when it has another.
async fn insert_credentials(
    ctx: &StepCtx<'_>,
    server: &Server,
    instance_id: &str,
) -> Result<(), StepError> {
    let owner = server.token.as_ref();
    let endpoint = server.access_token.as_ref();
    let credentials = [
        ("owner", owner),
        ("endpoint", endpoint.filter(|token| Some(*token) != owner)),
    ];
    for (role, token) in credentials {
        let Some(token) = token else { continue };
        let row = [
            ctx.id(&Uuid::new_v4().to_string()),
            ctx.id(instance_id),
            SLUG.into(),
            Expr::null(),
            role.into(),
            "setup".into(),
            "active".into(),
            token.as_str().into(),
            Expr::null(),
            Expr::null(),
            "{}".into(),
            ctx.now_micros(),
            ctx.now_micros(),
        ];
        insert_link(ctx, row).await?;
    }
    Ok(())
}

async fn insert_user_links(
    ctx: &StepCtx<'_>,
    server: &Server,
    instance_id: &str,
) -> Result<(), StepError> {
    for link in &server.links {
        let status = if link.enabled { "active" } else { "disabled" };
        let row = [
            ctx.id(&link.new_id),
            ctx.id(instance_id),
            SLUG.into(),
            ctx.id(&link.user_id),
            "user".into(),
            "admin_mapped".into(),
            status.into(),
            Expr::val(link.token.clone()),
            Expr::val(link.remote_id.clone()),
            Expr::val(link.remote_name.clone()),
            "{}".into(),
            ctx.now_micros(),
            ctx.now_micros(),
        ];
        insert_link(ctx, row).await?;
    }
    Ok(())
}

/// Every synced state of the server, and the ids of those that cannot be read.
///
/// Elixir joined the mappings with one condition for both kinds of item, which
/// no index serves; this finds the same ones.
async fn read_states(
    ctx: &StepCtx<'_>,
    server: &Server,
) -> Result<(Vec<State>, Vec<String>), StepError> {
    let sql = "SELECT CAST(s.id AS TEXT), CAST(s.user_id AS TEXT) AS user_id, \
               coalesce(e.remote_id, i.remote_id) AS rating_key, s.synced_watched, \
               CAST(s.synced_position_seconds AS BIGINT) AS position, s.synced_at, \
               s.remote_last_watched_at \
               FROM watch_sync_states s \
               LEFT JOIN remote_item_mappings e ON e.provider = s.provider \
               AND e.provider_instance_id = s.provider_instance_id \
               AND e.episode_id = s.episode_id \
               LEFT JOIN remote_item_mappings i ON i.provider = s.provider \
               AND i.provider_instance_id = s.provider_instance_id \
               AND i.media_item_id = s.media_item_id \
               AND i.episode_id IS NULL AND s.episode_id IS NULL \
               WHERE s.provider = 'plex' AND s.provider_instance_id = $1 \
               AND s.synced_at IS NOT NULL";
    let rows = ctx.statement(sql, [server.id.as_str().into()]);
    let (mut states, mut unreadable) = (Vec::new(), Vec::new());
    for row in &ctx.txn.query_all_raw(rows).await? {
        match read_state(&Record::new("watch_sync_states", row)?) {
            Ok(state) => states.push(state),
            Err(row) => {
                row.warn("Left a watch state as it is; Plex will sync the item as a new one");
                unreadable.push(row.id);
            }
        }
    }
    Ok((states, unreadable))
}

fn read_state(record: &Record<'_>) -> Result<State, Unreadable> {
    Ok(State {
        user_id: record.get("user_id")?,
        rating_key: record.get("rating_key")?,
        watched: record.get("synced_watched")?,
        position: record.get("position")?,
        synced_at: record.get("synced_at")?,
        remote_last_watched_at: record.get("remote_last_watched_at")?,
    })
}

/// A key of the plugin's store, and its value.
type Entry = (String, String);

/// The advertised addresses. A server found through plex.tv may have no other.
fn server_info(server: &Server) -> Option<Entry> {
    let info = json!({
        "machine_identifier": server.machine_identifier,
        "name": server.name,
        "candidates": server.addresses,
    });
    (!server.addresses.is_empty()).then(|| ("server/info".to_owned(), info.to_string()))
}

/// A link that names no account used the owner's token: the server has no
/// Plex Home.
fn uses_owner(server: &Server) -> impl Iterator<Item = Entry> {
    let links = server.links.iter().filter(|link| link.remote_id.is_none());
    links.map(|link| (format!("link/{}/uses_owner", link.new_id), "1".to_owned()))
}

/// The newest state of each Plex item and user. Without a mapping there is no
/// key for one, and the plugin treats the item as never synced.
fn item_states(server: &Server, states: &[State]) -> Vec<Entry> {
    let mut newest: BTreeMap<(&str, &str), &State> = BTreeMap::new();
    for state in states {
        if let Some(rating_key) = &state.rating_key {
            newest
                .entry((&state.user_id, rating_key))
                .and_modify(|kept| {
                    if state.synced_at > kept.synced_at {
                        *kept = state;
                    }
                })
                .or_insert(state);
        }
    }
    let entries = newest
        .into_iter()
        .filter_map(|((user_id, rating_key), state)| {
            let link = server.links.iter().find(|link| link.user_id == user_id)?;
            let value = json!({
                "watched": state.watched,
                "position": state.position,
                "synced_at": iso(state.synced_at),
                "remote_last_watched_at": state.remote_last_watched_at.map(iso),
            });
            let key = format!("link/{}/state/{rating_key}", link.new_id);
            Some((key, value.to_string()))
        });
    entries.collect()
}

fn iso(at: UtcSeconds) -> String {
    at.get().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// How far each user's history was read: the newest state, mapped or not.
fn pull_cursors(server: &Server, states: &[State]) -> Vec<Entry> {
    let cursors = server.links.iter().filter_map(|link| {
        let of_user = states.iter().filter(|state| state.user_id == link.user_id);
        let newest = of_user.map(|state| state.synced_at).max()?;
        let key = format!("link/{}/cursor/pull", link.new_id);
        Some((key, newest.get().timestamp().to_string()))
    });
    cursors.collect()
}

async fn insert_entries(
    ctx: &StepCtx<'_>,
    entries: &[Entry],
    instance_id: &str,
    plugin_id: &str,
) -> Result<(), StepError> {
    let columns = [
        "id",
        "plugin_config_id",
        "instance_id",
        "plugin_slug",
        "key",
        "value",
        "inserted_at",
        "updated_at",
    ];
    for page in entries.chunks(STORE_PAGE) {
        let rows = page.iter().map(|(key, value)| {
            [
                ctx.id(&Uuid::new_v4().to_string()),
                ctx.id(plugin_id),
                ctx.id(instance_id),
                SLUG.into(),
                key.as_str().into(),
                value.as_str().into(),
                ctx.now_micros(),
                ctx.now_micros(),
            ]
        });
        let mut insert = insert("plugin_kv", columns, rows)?;
        insert.on_conflict(OnConflict::new().do_nothing().to_owned());
        ctx.txn.execute(&insert).await?;
    }
    Ok(())
}

async fn move_sync_runs(
    ctx: &StepCtx<'_>,
    server: &Server,
    instance_id: &str,
) -> Result<(), StepError> {
    ctx.execute(
        "UPDATE sync_runs SET provider = 'plugin:plex', provider_instance_id = $2 \
         WHERE provider = 'plex' AND provider_instance_id = $1",
        [server.id.as_str().into(), instance_id.into()],
    )
    .await
}

/// Removes the server and what belonged to it, except the states that could
/// not be read.
async fn delete_native(
    ctx: &StepCtx<'_>,
    server: &Server,
    unreadable: &[String],
) -> Result<(), StepError> {
    let id = || sea_orm::Value::from(server.id.as_str());
    let of_server = "WHERE provider = 'plex' AND provider_instance_id = $1";
    let sql = format!("DELETE FROM remote_item_mappings {of_server}");
    ctx.execute(&sql, [id()]).await?;

    let sql = format!("DELETE FROM watch_sync_states {of_server}");
    if unreadable.is_empty() {
        ctx.execute(&sql, [id()]).await?;
    } else {
        // Only on SQLite: a PostgreSQL column holds nothing of another type.
        let sql = format!("{sql} AND id NOT IN (SELECT value FROM json_each($2))");
        let kept = Value::from(unreadable).to_string();
        ctx.execute(&sql, [id(), kept.into()]).await?;
    }

    let parameter = ctx.id_parameter("$1");
    let sql =
        format!("DELETE FROM media_server_user_links WHERE media_server_config_id = {parameter}");
    ctx.execute(&sql, [id()]).await?;
    let sql = format!("DELETE FROM media_server_configs WHERE id = {parameter}");
    ctx.execute(&sql, [id()]).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Elixir 0.21 answers for the same texts.
    #[test]
    fn addresses_are_read_as_elixir_does() {
        let cases = [
            (
                "https://A.example.test:32443/web",
                Some(("https", "a.example.test", 32443)),
            ),
            ("HTTP://X:/a", Some(("http", "x", 80))),
            ("https://H#f", Some(("https", "h", 443))),
            (
                "http://u:p@h.example.test:81?x",
                Some(("http", "h.example.test", 81)),
            ),
            ("http://a@b@c:9", Some(("http", "c", 9))),
            ("http://[fd00::5]:32400/", Some(("http", "fd00::5", 32400))),
            ("http://h:80a", Some(("http", "h", 80))),
            ("http://h:abc", Some(("http", "h", 80))),
            ("http://h:00080", Some(("http", "h", 80))),
            ("http:// spaced :7", Some(("http", " spaced ", 7))),
            ("http://a\nb:5", Some(("http", "a\nb", 5))),
            ("https://ÉX.test", Some(("https", "éx.test", 443))),
            ("http://[]:1", None),
            ("http://[::1", None),
            ("http://:80", None),
            ("http:/x", None),
            ("//x", None),
            ("ftp://x", None),
            ("httpsx://a", None),
        ];
        for (uri, expected) in cases {
            let expected = expected
                .map(|(scheme, host, port)| json!({"scheme": scheme, "host": host, "port": port}));
            assert_eq!(endpoint(uri), expected, "{uri:?}");
        }
    }
}
