//! One movie's or episode's progress row: reads, writes with Elixir's
//! `Progress.changeset/3` rules, the watched marks, and the `playback.*`
//! activity records (`Mydia.Playback.save_progress/4`, `mark_watched/3`,
//! `ensure_watched/3`, `delete_progress/3`, `Events.playback_event/4`).
//!
//! A write computes `completion_percentage` (capped at 100), marks the row
//! watched at 90 % or more and never clears that flag; `watched` and
//! `last_watched_at` are always written, since Postgres has them `NOT
//! NULL` while SQLite rows Elixir wrote may hold NULL (read as unwatched).

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use mydia_events::EventBus;
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_library::PlayableFile;
use mydia_library::hooks::{ItemKey, ProgressData};
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, Condition, ConnectionTrait,
    DatabaseTransaction, EntityTrait as _, IntoActiveModel as _, ModelTrait as _, QueryFilter as _,
    QuerySelect as _,
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{Playback, PlaybackError};
use crate::entities::playback_progress::{self, Model};

/// `Progress.auto_mark_watched/2`: at or above this a row is watched.
pub const WATCHED_THRESHOLD: f64 = 90.0;
/// `@progress_bucket_size`: `progressed` is published once per 5 % band.
const BUCKET_SIZE: f64 = 5.0;
/// The origin of the player's writes.
pub const PLAYER: &str = "player";

/// A field of a write, as Ecto's `cast/3` sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attr {
    /// Not in the attributes: the row's value stays.
    Absent,
    /// Explicitly null.
    Null,
    Int(i64),
    /// Not castable to an integer (`is invalid`).
    Invalid,
}

impl Attr {
    /// A JSON request value: integers and integer strings cast, as Ecto's
    /// `:integer` type does; anything else is invalid.
    pub fn from_json(value: Option<&Value>) -> Attr {
        match value {
            None | Some(Value::Null) => Attr::Null,
            Some(Value::Number(n)) => n.as_i64().map_or(Attr::Invalid, Attr::Int),
            Some(Value::String(s)) => s.parse::<i64>().map_or(Attr::Invalid, Attr::Int),
            Some(_) => Attr::Invalid,
        }
    }
}

/// `playback_progress` row as the hooks and GraphQL `Progress` see it
/// (`watched` NULL reads as false).
pub fn to_data(row: &Model) -> ProgressData {
    ProgressData {
        position_seconds: row.position_seconds,
        duration_seconds: Some(row.duration_seconds),
        completion_percentage: Some(row.completion_percentage.0),
        watched: row.watched == Some(true),
        last_watched_at: row.last_watched_at.map(UtcSeconds::get),
    }
}

fn key_filter(user: Uuid, key: ItemKey) -> Condition {
    let base = Condition::all().add(playback_progress::Column::UserId.eq(DbUuid(user)));
    match key {
        ItemKey::Movie(id) => base
            .add(playback_progress::Column::MediaItemId.eq(DbUuid(id)))
            .add(playback_progress::Column::EpisodeId.is_null()),
        ItemKey::Episode(id) => base.add(playback_progress::Column::EpisodeId.eq(DbUuid(id))),
    }
}

/// `playback_resource/1`: the record's resource and its id key.
fn resource(key: ItemKey) -> (&'static str, Uuid, &'static str) {
    match key {
        ItemKey::Movie(id) => ("media_item", id, "media_item_id"),
        ItemKey::Episode(id) => ("episode", id, "episode_id"),
    }
}

/// `Events.playback_event/4`: a `playback.<action>` activity record with
/// the id key merged into `meta`.
fn publish(events: &EventBus, action: &str, user: Uuid, key: ItemKey, meta: Value) {
    let (resource_type, id, id_key) = resource(key);
    let mut metadata = json!({ id_key: id.to_string() });
    if let (Some(out), Value::Object(meta)) = (metadata.as_object_mut(), meta) {
        out.extend(meta);
    }
    events.publish(ActivityRecord {
        category: "playback".to_owned(),
        kind: format!("playback.{action}"),
        actor_type: Some("user".to_owned()),
        actor_id: Some(user.to_string()),
        resource_type: Some(resource_type.to_owned()),
        resource_id: Some(id),
        severity: Severity::Info,
        metadata,
    });
}

/// `playback_meta/2`.
fn meta(row: &Model, origin: &str) -> Value {
    json!({
        "position_seconds": row.position_seconds,
        "duration_seconds": row.duration_seconds,
        "completion_percentage": row.completion_percentage.0,
        "watched": row.watched,
        "origin": origin,
    })
}

/// `Streaming.emit_playback_started/2`: a play of `file` began on this
/// server (a new direct, remux or HLS session, or a GraphQL session
/// start). A file that is neither an episode's nor an item's publishes
/// nothing.
pub fn publish_started(events: &EventBus, user: Uuid, file: &PlayableFile) {
    let key = match (file.episode_id, file.media_item_id) {
        (Some(episode), _) => ItemKey::Episode(episode),
        (None, Some(item)) => ItemKey::Movie(item),
        (None, None) => return,
    };
    publish(events, "started", user, key, json!({ "origin": PLAYER }));
}

/// `progress_bucket/1`: -1 without a row or a percentage.
fn bucket(row: Option<&Model>) -> i64 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "`trunc/1` of a percentage in 0..=100"
    )]
    row.map_or(-1, |r| {
        (r.completion_percentage.0 / BUCKET_SIZE).trunc() as i64
    })
}

fn apply(
    current: Option<i64>,
    attr: Attr,
    field: &'static str,
    errors: &mut BTreeMap<&'static str, Vec<String>>,
) -> (Option<i64>, bool) {
    match attr {
        Attr::Absent => (current, false),
        Attr::Null => (None, current.is_some()),
        Attr::Int(v) if i32::try_from(v).is_err() => {
            errors.entry(field).or_default().push("is invalid".into());
            (current, false)
        }
        Attr::Int(v) => (Some(v), current != Some(v)),
        Attr::Invalid => {
            errors.entry(field).or_default().push("is invalid".into());
            (current, false)
        }
    }
}

/// `cast` + `validate_required` + `validate_number` of position and
/// duration over the row's current values: the `(position, duration)` the
/// write leaves.
fn changeset(
    current: Option<&Model>,
    position: Attr,
    duration: Attr,
) -> Result<(i64, i64), PlaybackError> {
    let mut errors = BTreeMap::new();
    let (position, pos_changed) = apply(
        current.map(|r| i64::from(r.position_seconds)),
        position,
        "position_seconds",
        &mut errors,
    );
    let (duration, dur_changed) = apply(
        current.map(|r| i64::from(r.duration_seconds)),
        duration,
        "duration_seconds",
        &mut errors,
    );
    for (field, value) in [
        ("position_seconds", position),
        ("duration_seconds", duration),
    ] {
        if value.is_none() && !errors.contains_key(field) {
            errors
                .entry(field)
                .or_default()
                .push("can't be blank".into());
        }
    }
    if pos_changed && position.is_some_and(|p| p < 0) {
        errors
            .entry("position_seconds")
            .or_default()
            .push("must be greater than or equal to 0".into());
    }
    if dur_changed && duration.is_some_and(|d| d <= 0) {
        errors
            .entry("duration_seconds")
            .or_default()
            .push("must be greater than 0".into());
    }
    match position.zip(duration) {
        Some(values) if errors.is_empty() => Ok(values),
        _ => Err(PlaybackError::Invalid(errors)),
    }
}

/// `get_progress/2` over any connection.
async fn find_progress<C: ConnectionTrait>(
    conn: &C,
    user: Uuid,
    key: ItemKey,
) -> Result<Option<Model>, sea_orm::DbErr> {
    playback_progress::Entity::find()
        .filter(key_filter(user, key))
        .one(conn)
        .await
}

impl Playback {
    /// `get_progress/2`.
    pub async fn get(&self, user: Uuid, key: ItemKey) -> Result<Option<Model>, PlaybackError> {
        Ok(find_progress(self.db.conn(), user, key).await?)
    }

    /// [`Playback::get`] inside the caller's transaction.
    pub async fn get_in(
        &self,
        txn: &DatabaseTransaction,
        user: Uuid,
        key: ItemKey,
    ) -> Result<Option<Model>, PlaybackError> {
        Ok(find_progress(txn, user, key).await?)
    }

    /// `user`'s rows for `keys` as the hooks see them.
    pub async fn progress_for(
        &self,
        user: Uuid,
        keys: &[ItemKey],
    ) -> Result<HashMap<ItemKey, ProgressData>, PlaybackError> {
        let mut out = HashMap::new();
        let (mut items, mut eps) = (Vec::new(), Vec::new());
        for k in keys {
            match k {
                ItemKey::Movie(id) => items.push(DbUuid(*id)),
                ItemKey::Episode(id) => eps.push(DbUuid(*id)),
            }
        }
        for chunk in items.chunks(500) {
            let rows = playback_progress::Entity::find()
                .filter(playback_progress::Column::UserId.eq(DbUuid(user)))
                .filter(playback_progress::Column::EpisodeId.is_null())
                .filter(playback_progress::Column::MediaItemId.is_in(chunk.iter().copied()))
                .all(self.db.conn())
                .await?;
            for row in rows {
                if let Some(id) = row.media_item_id {
                    out.insert(ItemKey::Movie(id.0), to_data(&row));
                }
            }
        }
        for chunk in eps.chunks(500) {
            let rows = playback_progress::Entity::find()
                .filter(playback_progress::Column::UserId.eq(DbUuid(user)))
                .filter(playback_progress::Column::EpisodeId.is_in(chunk.iter().copied()))
                .all(self.db.conn())
                .await?;
            for row in rows {
                if let Some(id) = row.episode_id {
                    out.insert(ItemKey::Episode(id.0), to_data(&row));
                }
            }
        }
        Ok(out)
    }

    /// `Deletion.in_use?/2`'s progress query: whether a user other than
    /// `user_id` has a progress row for `media_item_id` or one of
    /// `episode_ids`.
    pub async fn has_progress_by_others(
        &self,
        user_id: Uuid,
        media_item_id: Uuid,
        episode_ids: &[Uuid],
    ) -> Result<bool, PlaybackError> {
        let others = playback_progress::Column::UserId.ne(DbUuid(user_id));
        let item = playback_progress::Entity::find()
            .filter(others.clone())
            .filter(playback_progress::Column::MediaItemId.eq(DbUuid(media_item_id)))
            .limit(1)
            .one(self.db.conn())
            .await?;
        if item.is_some() {
            return Ok(true);
        }
        for chunk in episode_ids.chunks(500) {
            let keys: Vec<DbUuid> = chunk.iter().copied().map(DbUuid).collect();
            let row = playback_progress::Entity::find()
                .filter(others.clone())
                .filter(playback_progress::Column::EpisodeId.is_in(keys))
                .limit(1)
                .one(self.db.conn())
                .await?;
            if row.is_some() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `save_progress/4`: writes `position`/`duration` for `user`, then
    /// publishes `finished` on the unwatched-to-watched edge, else
    /// `progressed` when the percentage enters another 5 % band.
    pub async fn update(
        &self,
        user: Uuid,
        key: ItemKey,
        position: Attr,
        duration: Attr,
        origin: &str,
    ) -> Result<Model, PlaybackError> {
        let playback = self.clone();
        let origin = origin.to_owned();
        let txn_origin = origin.clone();
        let (row, action) = self
            .db
            .write_txn_with(move |txn| {
                Box::pin(async move {
                    playback
                        .write_on(txn, user, key, position, duration, None, None, &txn_origin)
                        .await
                })
            })
            .await?;
        if let Some(action) = action {
            publish(&self.events, action, user, key, meta(&row, &origin));
        }
        Ok(row)
    }

    /// [`Playback::update`] inside the caller's transaction.
    pub async fn update_in(
        &self,
        txn: &DatabaseTransaction,
        user: Uuid,
        key: ItemKey,
        position: Attr,
        duration: Attr,
        origin: &str,
    ) -> Result<Model, PlaybackError> {
        let (row, action) = self
            .write_on(txn, user, key, position, duration, None, None, origin)
            .await?;
        if let Some(action) = action {
            publish(&self.events, action, user, key, meta(&row, origin));
        }
        Ok(row)
    }

    /// `save_progress/4` with `authoritative_watched: true`: writes the
    /// remote's watch flag as given (the 90 % auto-mark does not override
    /// it) and stamps `last_watched_at` with the remote's watch time.
    #[expect(clippy::too_many_arguments, reason = "the save_progress fields")]
    pub async fn save_authoritative(
        &self,
        user: Uuid,
        key: ItemKey,
        position: i32,
        duration: i32,
        watched: bool,
        last_watched_at: Option<DateTime<Utc>>,
        origin: &str,
    ) -> Result<Model, PlaybackError> {
        let playback = self.clone();
        let origin = origin.to_owned();
        let txn_origin = origin.clone();
        let (row, action) = self
            .db
            .write_txn_with(move |txn| {
                Box::pin(async move {
                    playback
                        .write_on(
                            txn,
                            user,
                            key,
                            Attr::Int(i64::from(position)),
                            Attr::Int(i64::from(duration)),
                            Some(watched),
                            last_watched_at,
                            &txn_origin,
                        )
                        .await
                })
            })
            .await?;
        if let Some(action) = action {
            publish(&self.events, action, user, key, meta(&row, &origin));
        }
        Ok(row)
    }

    /// [`Playback::save_authoritative`] inside the caller's transaction.
    #[expect(clippy::too_many_arguments, reason = "the save_progress fields")]
    pub async fn save_authoritative_in(
        &self,
        txn: &DatabaseTransaction,
        user: Uuid,
        key: ItemKey,
        position: i32,
        duration: i32,
        watched: bool,
        last_watched_at: Option<DateTime<Utc>>,
        origin: &str,
    ) -> Result<Model, PlaybackError> {
        let (row, action) = self
            .write_on(
                txn,
                user,
                key,
                Attr::Int(i64::from(position)),
                Attr::Int(i64::from(duration)),
                Some(watched),
                last_watched_at,
                origin,
            )
            .await?;
        if let Some(action) = action {
            publish(&self.events, action, user, key, meta(&row, origin));
        }
        Ok(row)
    }

    /// `get_progress_duration/1`: the duration on any user's progress row
    /// for the content, or `None`. Reads one row, as Elixir's query does.
    pub async fn progress_duration(&self, key: ItemKey) -> Result<Option<i32>, PlaybackError> {
        let rows = match key {
            ItemKey::Movie(id) => {
                playback_progress::Entity::find()
                    .filter(playback_progress::Column::MediaItemId.eq(DbUuid(id)))
                    .one(self.db.conn())
                    .await?
            }
            ItemKey::Episode(id) => {
                playback_progress::Entity::find()
                    .filter(playback_progress::Column::EpisodeId.eq(DbUuid(id)))
                    .one(self.db.conn())
                    .await?
            }
        };
        Ok(rows.and_then(|row| (row.duration_seconds > 0).then_some(row.duration_seconds)))
    }

    #[expect(clippy::too_many_arguments, reason = "the save_progress fields")]
    async fn write_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        user: Uuid,
        key: ItemKey,
        position: Attr,
        duration: Attr,
        watched_override: Option<bool>,
        last_watched_at: Option<DateTime<Utc>>,
        origin: &str,
    ) -> Result<(Model, Option<&'static str>), PlaybackError> {
        let previous = find_progress(conn, user, key).await?;
        let (position, duration) = changeset(previous.as_ref(), position, duration)?;
        #[expect(clippy::cast_precision_loss, reason = "seconds of media")]
        let pct = (position as f64 / duration as f64 * 100.0).min(100.0);
        let was_watched = previous.as_ref().and_then(|p| p.watched);
        let watched = match watched_override {
            Some(value) => Some(value),
            None if pct >= WATCHED_THRESHOLD => Some(true),
            None => {
                // Never cleared; a new row starts unwatched. A NULL Elixir
                // wrote on SQLite is written as false.
                Some(was_watched.unwrap_or(false))
            }
        };
        let now = UtcSeconds::new(self.clock.now());
        let watched_at = last_watched_at.map_or(now, UtcSeconds::new);
        let (position, duration) = (
            i32::try_from(position).unwrap_or(i32::MAX),
            i32::try_from(duration).unwrap_or(i32::MAX),
        );
        let row = if let Some(existing) = &previous {
            let mut active = existing.clone().into_active_model();
            active.position_seconds = Set(position);
            active.duration_seconds = Set(duration);
            active.completion_percentage = Set(DbFloat(pct));
            active.watched = Set(watched);
            active.last_watched_at = Set(Some(watched_at));
            active.last_write_origin = Set(Some(origin.to_owned()));
            active.updated_at = Set(now);
            active.update(conn).await?
        } else {
            let (media_item_id, episode_id) = match key {
                ItemKey::Movie(id) => (Some(DbUuid(id)), None),
                ItemKey::Episode(id) => (None, Some(DbUuid(id))),
            };
            playback_progress::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                user_id: Set(DbUuid(user)),
                media_item_id: Set(media_item_id),
                episode_id: Set(episode_id),
                position_seconds: Set(position),
                duration_seconds: Set(duration),
                completion_percentage: Set(DbFloat(pct)),
                watched: Set(watched),
                last_watched_at: Set(Some(watched_at)),
                inserted_at: Set(now),
                updated_at: Set(now),
                last_write_origin: Set(Some(origin.to_owned())),
            }
            .insert(conn)
            .await?
        };
        let action = if row.watched == Some(true) && was_watched != Some(true) {
            Some("finished")
        } else if bucket(previous.as_ref()) != bucket(Some(&row)) {
            Some("progressed")
        } else {
            None
        };
        Ok((row, action))
    }

    /// `PlaybackResolver.mark_watched/2`: marks the row watched (stamping
    /// `last_watched_at`), or writes a synthetic watched row (`0 / 1`)
    /// when there is none. `finished` only on the unwatched-to-watched
    /// edge.
    pub async fn mark_watched(
        &self,
        user: Uuid,
        key: ItemKey,
        origin: &str,
    ) -> Result<Model, PlaybackError> {
        let playback = self.clone();
        let origin = origin.to_owned();
        let txn_origin = origin.clone();
        let (row, action) = self
            .db
            .write_txn_with(move |txn| {
                Box::pin(async move { playback.mark_watched_on(txn, user, key, &txn_origin).await })
            })
            .await?;
        if let Some(action) = action {
            publish(&self.events, action, user, key, meta(&row, &origin));
        }
        Ok(row)
    }

    /// [`Playback::mark_watched`] inside the caller's transaction.
    pub async fn mark_watched_in(
        &self,
        txn: &DatabaseTransaction,
        user: Uuid,
        key: ItemKey,
        origin: &str,
    ) -> Result<Model, PlaybackError> {
        let (row, action) = self.mark_watched_on(txn, user, key, origin).await?;
        if let Some(action) = action {
            publish(&self.events, action, user, key, meta(&row, origin));
        }
        Ok(row)
    }

    async fn mark_watched_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        user: Uuid,
        key: ItemKey,
        origin: &str,
    ) -> Result<(Model, Option<&'static str>), PlaybackError> {
        match find_progress(conn, user, key).await? {
            Some(existing) => self.flag_watched_on(conn, existing, origin).await,
            None => {
                self.write_on(
                    conn,
                    user,
                    key,
                    Attr::Int(0),
                    Attr::Int(1),
                    Some(true),
                    None,
                    origin,
                )
                .await
            }
        }
    }

    /// `ensure_watched/3`: nothing for an already watched row (no write,
    /// no record), else as [`Playback::mark_watched`].
    pub(crate) async fn ensure_watched(
        &self,
        user: Uuid,
        key: ItemKey,
        origin: &str,
    ) -> Result<(), PlaybackError> {
        self.ensure_watched_at(user, key, None, origin).await
    }

    /// [`ensure_watched`](Self::ensure_watched) with the remote watch time
    /// for a row it creates; an existing unwatched row is marked watched the
    /// player way (stamping now), as Elixir's `ensure_watched/3` does.
    pub async fn ensure_watched_at(
        &self,
        user: Uuid,
        key: ItemKey,
        watched_at: Option<DateTime<Utc>>,
        origin: &str,
    ) -> Result<(), PlaybackError> {
        let playback = self.clone();
        let origin = origin.to_owned();
        let txn_origin = origin.clone();
        let (row, action) = self
            .db
            .write_txn_with(move |txn| {
                Box::pin(async move {
                    playback
                        .ensure_watched_at_on(txn, user, key, watched_at, &txn_origin)
                        .await
                })
            })
            .await?;
        if let Some(action) = action
            && let Some(row) = row
        {
            publish(&self.events, action, user, key, meta(&row, &origin));
        }
        Ok(())
    }

    /// [`Playback::ensure_watched_at`] inside the caller's transaction.
    pub async fn ensure_watched_at_in(
        &self,
        txn: &DatabaseTransaction,
        user: Uuid,
        key: ItemKey,
        watched_at: Option<DateTime<Utc>>,
        origin: &str,
    ) -> Result<(), PlaybackError> {
        let (row, action) = self
            .ensure_watched_at_on(txn, user, key, watched_at, origin)
            .await?;
        if let Some(action) = action
            && let Some(row) = row
        {
            publish(&self.events, action, user, key, meta(&row, origin));
        }
        Ok(())
    }

    async fn ensure_watched_at_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        user: Uuid,
        key: ItemKey,
        watched_at: Option<DateTime<Utc>>,
        origin: &str,
    ) -> Result<(Option<Model>, Option<&'static str>), PlaybackError> {
        match find_progress(conn, user, key).await? {
            Some(row) if row.watched == Some(true) => Ok((None, None)),
            Some(row) => {
                let (row, action) = self.flag_watched_on(conn, row, origin).await?;
                Ok((Some(row), action))
            }
            None => {
                let (row, action) = self
                    .write_on(
                        conn,
                        user,
                        key,
                        Attr::Int(0),
                        Attr::Int(1),
                        Some(true),
                        watched_at,
                        origin,
                    )
                    .await?;
                Ok((Some(row), action))
            }
        }
    }

    /// `mark_watched/3` on an existing row.
    async fn flag_watched_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        existing: Model,
        origin: &str,
    ) -> Result<(Model, Option<&'static str>), PlaybackError> {
        let was_watched = existing.watched == Some(true);
        let now = UtcSeconds::new(self.clock.now());
        let mut active = existing.into_active_model();
        active.watched = Set(Some(true));
        active.last_watched_at = Set(Some(now));
        active.last_write_origin = Set(Some(origin.to_owned()));
        active.updated_at = Set(now);
        let row = active.update(conn).await?;
        let action = (!was_watched).then_some("finished");
        Ok((row, action))
    }

    /// `delete_progress/3` ("mark as unwatched"): deletes the row and
    /// publishes `unwatched` with its last values. `NotFound` without one.
    pub async fn mark_unwatched(
        &self,
        user: Uuid,
        key: ItemKey,
        origin: &str,
    ) -> Result<(), PlaybackError> {
        let playback = self.clone();
        let origin = origin.to_owned();
        let record = self
            .db
            .write_txn_with(move |txn| {
                Box::pin(async move { playback.mark_unwatched_on(txn, user, key, &origin).await })
            })
            .await?;
        publish(&self.events, "unwatched", user, key, record);
        Ok(())
    }

    /// [`Playback::mark_unwatched`] inside the caller's transaction.
    pub async fn mark_unwatched_in(
        &self,
        txn: &DatabaseTransaction,
        user: Uuid,
        key: ItemKey,
        origin: &str,
    ) -> Result<(), PlaybackError> {
        let record = self.mark_unwatched_on(txn, user, key, origin).await?;
        publish(&self.events, "unwatched", user, key, record);
        Ok(())
    }

    async fn mark_unwatched_on<C: ConnectionTrait>(
        &self,
        conn: &C,
        user: Uuid,
        key: ItemKey,
        origin: &str,
    ) -> Result<Value, PlaybackError> {
        let Some(row) = find_progress(conn, user, key).await? else {
            return Err(PlaybackError::NotFound);
        };
        let record = meta(&row, origin);
        row.delete(conn).await?;
        Ok(record)
    }
}

/// One episode progress row, any user (`SmartSpace.Loader`'s watches).
#[derive(Debug, Clone, PartialEq)]
pub struct EpisodeWatch {
    pub user_id: Uuid,
    pub episode_id: Uuid,
    /// `watched`, `false` when NULL.
    pub watched: bool,
    pub last_watched_at: Option<DateTime<Utc>>,
}

impl Playback {
    /// Every user's progress rows on `episode_ids`, by insertion time then
    /// id.
    pub async fn episode_watches(
        &self,
        episode_ids: &[Uuid],
    ) -> Result<Vec<EpisodeWatch>, PlaybackError> {
        let mut rows = Vec::new();
        for chunk in episode_ids.chunks(500) {
            rows.extend(
                playback_progress::Entity::find()
                    .filter(
                        playback_progress::Column::EpisodeId
                            .is_in(chunk.iter().copied().map(DbUuid)),
                    )
                    .all(self.db.conn())
                    .await?,
            );
        }
        rows.sort_by(|a, b| {
            (a.inserted_at.get(), a.id.0.to_string())
                .cmp(&(b.inserted_at.get(), b.id.0.to_string()))
        });
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                Some(EpisodeWatch {
                    user_id: r.user_id.0,
                    episode_id: r.episode_id?.0,
                    watched: r.watched == Some(true),
                    last_watched_at: r.last_watched_at.map(UtcSeconds::get),
                })
            })
            .collect())
    }
}
