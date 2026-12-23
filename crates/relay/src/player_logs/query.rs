//! `MetadataRelay.PlayerLogs.Query` and the `source/1` of `LogsRawController`:
//! the filters `GET /logs/raw` accepts, the line format it prints, and the
//! header and ordered chunk files a query reads.
//!
//! Times are epoch milliseconds, the unit of every record's `t`. A device
//! query with no `since` covers the last hour; a report query covers the whole
//! report.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

use chrono::{DateTime, FixedOffset, TimeZone as _, Utc};
use mydia_core::error::{Classify, ErrorKind};
use regex::Regex;
use sea_orm::ExprTrait as _;
use sea_orm::sea_query::Func;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _};
use serde_json::Value;

use super::PlayerLogs;
use crate::db::entities::{player_log_chunks, player_log_devices, player_log_reports};
use crate::inspect;

const DEFAULT_SINCE_MS: i64 = 3_600_000;
/// `raw_max_lines` at the pin (never overridden): the default.
pub const DEFAULT_MAX_LINES: usize = 200_000;
/// `level/1`'s refusal.
pub const LEVEL_ERROR: &str = "level must be debug, info, warn or error";
/// `DateTime.from_unix/2`'s range in milliseconds: years 0000 to 9999.
const UNIX_MS_RANGE: std::ops::RangeInclusive<i64> = -62_167_219_200_000..=253_402_300_799_999;

#[expect(clippy::expect_used, reason = "a static pattern")]
static DURATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([0-9]+)([smhd])$").expect("static pattern"));

/// Why a query could not be parsed or resolved, as `LogsRawController` maps
/// them: `Invalid` is a 400 whose body is the message and a newline,
/// `NotFound` a 404 `No logs for that device or code`, `Ambiguous` a 409 that
/// lists the devices, `Db` a 500.
#[derive(Debug, thiserror::Error)]
pub enum QueryError {
    #[error("{0}")]
    Invalid(String),
    #[error("no logs for that device or code")]
    NotFound,
    /// Several devices carry the name, most recently seen first.
    #[error("several devices have that name")]
    Ambiguous(Vec<player_log_devices::Model>),
    #[error("database error: {0}")]
    Db(#[from] sea_orm::DbErr),
}

impl Classify for QueryError {
    fn kind(&self) -> ErrorKind {
        match self {
            QueryError::Invalid(_) => ErrorKind::Invalid,
            QueryError::NotFound => ErrorKind::NotFound,
            QueryError::Ambiguous(_) => ErrorKind::Conflict,
            QueryError::Db(_) => ErrorKind::Internal,
        }
    }
}

/// The filters of one `GET /logs/raw`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub device: Option<String>,
    pub code: Option<String>,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub session: Option<String>,
    /// Lower-cased.
    pub grep: Option<String>,
    pub min_level: u8,
    pub tags: Vec<String>,
    pub max_lines: usize,
}

/// One stored file a query reads, with `Store::stream_lines(&chunk.path)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkRef {
    pub id: i64,
    /// Relative to the log directory.
    pub path: String,
    pub first_t: i64,
    pub last_t: i64,
}

impl From<player_log_chunks::Model> for ChunkRef {
    fn from(chunk: player_log_chunks::Model) -> ChunkRef {
        ChunkRef {
            id: chunk.id,
            path: chunk.path,
            first_t: chunk.first_t,
            last_t: chunk.last_t,
        }
    }
}

fn level_rank(name: &str) -> Option<u8> {
    match name {
        "debug" => Some(0),
        "info" => Some(1),
        "warn" => Some(2),
        "error" => Some(3),
        _ => None,
    }
}

fn blank_to_nil(value: Option<&String>) -> Option<String> {
    value.filter(|v| !v.is_empty()).cloned()
}

impl Query {
    /// `Query.parse/2`.
    pub fn parse(params: &HashMap<String, String>, now_ms: i64) -> Result<Query, QueryError> {
        let (device, code) = target(params)?;
        let since = time(params.get("since").map(String::as_str), now_ms)?;
        let until = time(params.get("until").map(String::as_str), now_ms)?;
        let min_level = level(params.get("level").map(String::as_str))?;
        Ok(Query {
            since_ms: if since.is_none() && device.is_some() {
                Some(now_ms - DEFAULT_SINCE_MS)
            } else {
                since
            },
            device,
            code,
            until_ms: until,
            session: blank_to_nil(params.get("session")),
            grep: blank_to_nil(params.get("grep")).map(|g| g.to_lowercase()),
            min_level,
            tags: tags(params.get("tag").map(String::as_str)),
            max_lines: DEFAULT_MAX_LINES,
        })
    }

    /// `Query.matches?/2`: whether a decoded line (`None`: it did not decode)
    /// passes every filter.
    pub fn matches(&self, record: Option<&Value>) -> bool {
        let Some(map) = record.and_then(Value::as_object) else {
            return false;
        };
        let (Some(t), Some(level), Some(tag), Some(msg)) = (
            map.get("t").and_then(integer),
            map.get("l"),
            map.get("tag"),
            map.get("msg").and_then(Value::as_str),
        ) else {
            return false;
        };
        let rank = level.as_str().and_then(level_rank).unwrap_or(0);
        self.since_ms.is_none_or(|since| t >= i128::from(since))
            && self.until_ms.is_none_or(|until| t <= i128::from(until))
            && rank >= self.min_level
            && (self.tags.is_empty()
                || tag
                    .as_str()
                    .is_some_and(|tag| self.tags.iter().any(|t| t == tag)))
            && self
                .session
                .as_deref()
                .is_none_or(|session| map.get("sid").and_then(Value::as_str) == Some(session))
            && self
                .grep
                .as_deref()
                .is_none_or(|grep| msg.to_lowercase().contains(grep))
    }
}

/// An integer JSON number (`is_integer/1`: not `1.0`).
fn integer(value: &Value) -> Option<i128> {
    let n = value.as_number()?;
    n.as_i64()
        .map(i128::from)
        .or_else(|| n.as_u64().map(i128::from))
}

fn target(
    params: &HashMap<String, String>,
) -> Result<(Option<String>, Option<String>), QueryError> {
    if let Some(code) = params.get("code").filter(|c| !c.is_empty()) {
        return Ok((None, Some(code.to_uppercase())));
    }
    if let Some(device) = params.get("device").filter(|d| !d.is_empty()) {
        return Ok((Some(device.clone()), None));
    }
    Err(QueryError::Invalid(
        "Pass device=<id or name> or code=<LOG-...>".to_owned(),
    ))
}

fn level(value: Option<&str>) -> Result<u8, QueryError> {
    match value {
        None | Some("") => Ok(0),
        Some(name) => level_rank(&name.to_lowercase())
            .ok_or_else(|| QueryError::Invalid(LEVEL_ERROR.to_owned())),
    }
}

fn tags(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or("")
        .split(',')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `Query.time/2`: a duration before `now_ms` (`30s`, `30m`, `2h`, `3d`) or an
/// ISO 8601 time.
pub fn time(value: Option<&str>, now_ms: i64) -> Result<Option<i64>, QueryError> {
    let value = match value {
        None | Some("") => return Ok(None),
        Some(value) => value,
    };
    if let Some(captures) = DURATION.captures(value) {
        let unit: i64 = match &captures[2] {
            "s" => 1_000,
            "m" => 60_000,
            "h" => 3_600_000,
            _ => 86_400_000,
        };
        // An amount past i64 is a bignum in Elixir; saturate.
        let amount: i64 = captures[1].parse().unwrap_or(i64::MAX);
        return Ok(Some(now_ms.saturating_sub(amount.saturating_mul(unit))));
    }
    match parse_iso8601(value) {
        Some(at) => Ok(Some(at.timestamp_millis())),
        None => Err(QueryError::Invalid(format!(
            "Could not read {} as a duration (30m, 2h, 3d) or an ISO 8601 time",
            inspect::value(&Value::String(value.to_owned()))
        ))),
    }
}

/// `DateTime.from_iso8601/1`: a date, `T` or a space, a time with optional
/// fraction (`.` or `,`), and a required offset (`Z`, `+hh`, `+hhmm`,
/// `+hh:mm`).
fn parse_iso8601(value: &str) -> Option<DateTime<FixedOffset>> {
    let bytes = value.as_bytes();
    if bytes.len() < 11 || !value.is_ascii() || !matches!(bytes[10], b'T' | b't' | b' ') {
        return None;
    }
    let mut text = value.to_owned();
    text.replace_range(10..11, "T");
    text = text.replace(',', ".");
    // Split the offset off the end.
    let (body, offset) = if let Some(body) = text.strip_suffix(['Z', 'z']) {
        (body.to_owned(), "+00:00".to_owned())
    } else {
        let at = text.rfind(['+', '-']).filter(|at| *at > 10)?;
        let (body, sign_offset) = text.split_at(at);
        let digits: String = sign_offset[1..].chars().filter(|c| *c != ':').collect();
        if !digits.chars().all(|c| c.is_ascii_digit()) || !matches!(digits.len(), 2 | 4) {
            return None;
        }
        let minutes = if digits.len() == 4 {
            &digits[2..]
        } else {
            "00"
        };
        if sign_offset == "-00:00" || sign_offset == "-0000" || sign_offset == "-00" {
            return None;
        }
        (
            body.to_owned(),
            format!("{}{}:{}", &sign_offset[..1], &digits[..2], minutes),
        )
    };
    DateTime::parse_from_rfc3339(&format!("{body}{offset}")).ok()
}

/// `Query.format_line/1`: a record like `journalctl`, with its newline.
pub fn format_line(record: &Value) -> String {
    let t = record.get("t").and_then(integer).unwrap_or(0);
    let time = i64::try_from(t)
        .ok()
        .filter(|t| UNIX_MS_RANGE.contains(t))
        .and_then(|t| Utc.timestamp_millis_opt(t).single())
        .map_or_else(
            || t.to_string(),
            |at| at.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        );
    let level = record.get("l").and_then(Value::as_str).unwrap_or("");
    let tag = record.get("tag").and_then(Value::as_str).unwrap_or("");
    let sid = record.get("sid").and_then(Value::as_str).unwrap_or("-");
    let msg = record.get("msg").and_then(Value::as_str).unwrap_or("");
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{time} {:<5} [{tag}] sid={sid} {msg}",
        level.to_uppercase()
    );
    out
}

/// `LogsRawController.source/1`: the header line and the chunks to read, in
/// the order to stream them. A code reads the whole report; a device the
/// chunks that can hold records between `since_ms` and `until_ms`.
pub async fn source(
    logs: &PlayerLogs,
    query: &Query,
) -> Result<(String, Vec<ChunkRef>), QueryError> {
    if let Some(code) = &query.code {
        let report = logs.get_report(code).await?.ok_or(QueryError::NotFound)?;
        let device = logs.get_device(&report.device_id).await?;
        let mut header = format!(
            "# report {code} from {} at {}",
            describe(device.as_ref(), &report.device_id),
            report.inserted_at.get().format("%Y-%m-%dT%H:%M:%SZ"),
        );
        if let Some(note) = &report.note {
            header.push_str(" note: ");
            header.push_str(note);
        }
        header.push('\n');
        let chunks = logs.chunks_for_report(code).await?;
        return Ok((header, chunks.into_iter().map(ChunkRef::from).collect()));
    }
    let value = query.device.as_deref().unwrap_or("");
    let device = logs.resolve_device(value).await?;
    let chunks = logs
        .chunks_for_device(&device.device_id, query.since_ms, query.until_ms)
        .await?;
    Ok((
        format!("# device {}\n", describe(Some(&device), &device.device_id)),
        chunks.into_iter().map(ChunkRef::from).collect(),
    ))
}

fn describe(device: Option<&player_log_devices::Model>, id: &str) -> String {
    match device {
        Some(device) => {
            let details: Vec<&str> = [device.platform.as_deref(), device.app_version.as_deref()]
                .into_iter()
                .flatten()
                .collect();
            format!(
                "{} ({id}) {}",
                device.name.as_deref().unwrap_or("Unnamed device"),
                details.join(" ")
            )
            .trim_end()
            .to_owned()
        }
        None => format!("an unknown device ({id})"),
    }
}

impl PlayerLogs {
    /// `PlayerLogs.find_devices_by_name/1`: devices whose name matches
    /// exactly, ignoring case, most recently seen first.
    pub async fn find_devices_by_name(
        &self,
        name: &str,
    ) -> Result<Vec<player_log_devices::Model>, sea_orm::DbErr> {
        use player_log_devices::Column;
        player_log_devices::Entity::find()
            .filter(
                sea_orm::sea_query::Expr::expr(Func::lower(sea_orm::sea_query::Expr::col(
                    Column::Name,
                )))
                .eq(name.to_lowercase()),
            )
            .order_by_desc(Column::LastSeenAt)
            .all(self.db.conn())
            .await
    }

    /// `PlayerLogs.resolve_device/1`: a device by ID, or by a name only one
    /// device carries.
    pub async fn resolve_device(
        &self,
        value: &str,
    ) -> Result<player_log_devices::Model, QueryError> {
        if is_uuid(value)
            && let Some(device) = self.get_device(&value.to_lowercase()).await?
        {
            return Ok(device);
        }
        let mut devices = self.find_devices_by_name(value).await?;
        match devices.len() {
            0 => Err(QueryError::NotFound),
            1 => Ok(devices.remove(0)),
            _ => Err(QueryError::Ambiguous(devices)),
        }
    }

    /// `PlayerLogs.chunks_for_device/3`: the device's chunks that can hold
    /// records between `since_ms` and `until_ms`, oldest first.
    pub async fn chunks_for_device(
        &self,
        device_id: &str,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
    ) -> Result<Vec<player_log_chunks::Model>, sea_orm::DbErr> {
        use player_log_chunks::Column;
        let mut select = player_log_chunks::Entity::find()
            .filter(Column::DeviceId.eq(device_id))
            .filter(Column::LastT.gte(since_ms.unwrap_or(i64::MIN)));
        if let Some(until) = until_ms {
            select = select.filter(Column::FirstT.lte(until));
        }
        select
            .order_by_asc(Column::FirstT)
            .order_by_asc(Column::Id)
            .all(self.db.conn())
            .await
    }
}

/// One session of a device, summed over its chunks (`SessionSummary`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub sid: Option<String>,
    pub first_t: i64,
    pub last_t: i64,
    pub lines: i64,
}

impl PlayerLogs {
    /// `PlayerLogs.list_devices/0`: most recently seen first.
    pub async fn list_devices(&self) -> Result<Vec<player_log_devices::Model>, sea_orm::DbErr> {
        player_log_devices::Entity::find()
            .order_by_desc(player_log_devices::Column::LastSeenAt)
            .all(self.db.conn())
            .await
    }

    /// `PlayerLogs.list_recent_reports/1`: newest first.
    pub async fn list_recent_reports(
        &self,
        limit: u64,
    ) -> Result<Vec<player_log_reports::Model>, sea_orm::DbErr> {
        use sea_orm::QuerySelect as _;
        player_log_reports::Entity::find()
            .order_by_desc(player_log_reports::Column::InsertedAt)
            .limit(limit)
            .all(self.db.conn())
            .await
    }

    /// `PlayerLogs.active_device_ids/1`: the devices that sent a stream
    /// batch after `since` (truncated to the second).
    pub async fn active_device_ids(
        &self,
        since: DateTime<Utc>,
    ) -> Result<std::collections::HashSet<String>, sea_orm::DbErr> {
        use player_log_chunks::Column;
        use sea_orm::QuerySelect as _;
        let ids: Vec<String> = player_log_chunks::Entity::find()
            .select_only()
            .column(Column::DeviceId)
            .distinct()
            .filter(Column::Kind.eq("stream"))
            .filter(Column::InsertedAt.gt(mydia_db::types::UtcSeconds::new(since)))
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(ids.into_iter().collect())
    }

    /// `PlayerLogs.device_sessions/2`: the sessions across the device's
    /// newest `limit` chunks, newest first.
    pub async fn device_sessions(
        &self,
        device_id: &str,
        limit: u64,
    ) -> Result<Vec<SessionSummary>, sea_orm::DbErr> {
        use player_log_chunks::Column;
        use sea_orm::QuerySelect as _;
        let rows: Vec<String> = player_log_chunks::Entity::find()
            .select_only()
            .column(Column::Sessions)
            .filter(Column::DeviceId.eq(device_id))
            .order_by_desc(Column::LastT)
            .limit(limit)
            .into_tuple()
            .all(self.db.conn())
            .await?;
        // `Enum.group_by/2`'s map order: a `nil` session first, then IDs in
        // byte order; the sort by `last_t` is stable.
        let mut groups: std::collections::BTreeMap<Option<String>, SessionSummary> =
            std::collections::BTreeMap::new();
        for sessions in rows {
            let parts: Vec<Value> = serde_json::from_str(&sessions)
                .map_err(|e| sea_orm::DbErr::Custom(format!("chunk sessions: {e}")))?;
            for part in parts {
                let sid = part["sid"].as_str().map(str::to_owned);
                let (first, last, n) = (
                    part["first"].as_i64().unwrap_or_default(),
                    part["last"].as_i64().unwrap_or_default(),
                    part["n"].as_i64().unwrap_or_default(),
                );
                groups
                    .entry(sid.clone())
                    .and_modify(|s| {
                        s.first_t = Ord::min(s.first_t, first);
                        s.last_t = Ord::max(s.last_t, last);
                        s.lines += n;
                    })
                    .or_insert(SessionSummary {
                        sid,
                        first_t: first,
                        last_t: last,
                        lines: n,
                    });
            }
        }
        let mut sessions: Vec<SessionSummary> = groups.into_values().collect();
        sessions.sort_by_key(|s| std::cmp::Reverse(s.last_t));
        Ok(sessions)
    }
}

/// `Ecto.UUID.cast/1` on a 36-character string.
fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}
