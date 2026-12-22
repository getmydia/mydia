//! Fixture rows for the library listing tests, written with raw SQL in the
//! encodings Elixir uses (UUID text, ISO timestamps and dates, JSON text
//! metadata) so both backends see exactly what an Elixir install stores.
#![allow(
    dead_code,
    clippy::unwrap_used,
    reason = "test support: not every test uses every helper; setup failures must fail the test"
)]

use mydia_db::Db;
use mydia_db::harness::execute_all;
use serde_json::Value;
use uuid::Uuid;

pub mod fakes;

pub const TS: &str = "2026-08-18T21:01:36Z";

/// A media item to insert. `monitored` defaults to `TRUE`.
#[derive(Debug, Clone)]
pub struct Item {
    /// A fixed id (default: random).
    pub id: Option<Uuid>,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub monitored: Option<bool>,
    pub category: Option<String>,
    pub age: Option<i32>,
    pub metadata: Option<Value>,
    pub library_path_id: Option<Uuid>,
    pub inserted_at: String,
}

impl Item {
    pub fn new(title: &str) -> Item {
        Item {
            id: None,
            title: title.to_owned(),
            original_title: None,
            year: None,
            monitored: Some(true),
            category: None,
            age: None,
            metadata: None,
            library_path_id: None,
            inserted_at: TS.to_owned(),
        }
    }

    pub fn id(mut self, id: Uuid) -> Item {
        self.id = Some(id);
        self
    }

    pub fn year(mut self, year: i32) -> Item {
        self.year = Some(year);
        self
    }

    pub fn original_title(mut self, t: &str) -> Item {
        self.original_title = Some(t.to_owned());
        self
    }

    pub fn monitored(mut self, m: bool) -> Item {
        self.monitored = Some(m);
        self
    }

    pub fn category(mut self, c: &str) -> Item {
        self.category = Some(c.to_owned());
        self
    }

    pub fn age(mut self, a: i32) -> Item {
        self.age = Some(a);
        self
    }

    pub fn metadata(mut self, m: Value) -> Item {
        self.metadata = Some(m);
        self
    }

    pub fn library(mut self, id: Uuid) -> Item {
        self.library_path_id = Some(id);
        self
    }

    pub fn inserted_at(mut self, ts: &str) -> Item {
        ts.clone_into(&mut self.inserted_at);
        self
    }
}

/// A file to insert. Defaults: not trashed, not an extra.
#[derive(Debug, Clone, Default)]
pub struct File {
    pub library_path_id: Option<Uuid>,
    pub relative_path: Option<String>,
    pub resolution: Option<String>,
    pub size: Option<i64>,
    pub trashed: bool,
    pub extra_kind: Option<String>,
    pub inserted_at: Option<String>,
    pub bitrate: Option<i32>,
    pub codec: Option<String>,
    pub audio_codec: Option<String>,
    pub metadata: Option<Value>,
}

impl File {
    pub fn new() -> File {
        File::default()
    }

    /// The stored path, instead of `f/<id>.mkv`.
    pub fn path(mut self, p: &str) -> File {
        self.relative_path = Some(p.to_owned());
        self
    }

    pub fn library(mut self, id: Uuid) -> File {
        self.library_path_id = Some(id);
        self
    }

    pub fn resolution(mut self, r: &str) -> File {
        self.resolution = Some(r.to_owned());
        self
    }

    pub fn size(mut self, s: i64) -> File {
        self.size = Some(s);
        self
    }

    pub fn trashed(mut self) -> File {
        self.trashed = true;
        self
    }

    pub fn extra(mut self, kind: &str) -> File {
        self.extra_kind = Some(kind.to_owned());
        self
    }

    pub fn inserted_at(mut self, ts: &str) -> File {
        self.inserted_at = Some(ts.to_owned());
        self
    }

    pub fn bitrate(mut self, b: i32) -> File {
        self.bitrate = Some(b);
        self
    }

    pub fn codecs(mut self, video: &str, audio: &str) -> File {
        self.codec = Some(video.to_owned());
        self.audio_codec = Some(audio.to_owned());
        self
    }

    pub fn metadata(mut self, m: Value) -> File {
        self.metadata = Some(m);
        self
    }
}

/// An episode to insert. `monitored` defaults to `TRUE`.
#[derive(Debug, Clone)]
pub struct Episode {
    pub season: i32,
    pub number: i32,
    pub title: Option<String>,
    pub air_date: Option<String>,
    pub monitored: bool,
    pub metadata: Option<Value>,
}

impl Episode {
    pub fn new(season: i32, number: i32) -> Episode {
        Episode {
            season,
            number,
            title: None,
            air_date: None,
            monitored: true,
            metadata: None,
        }
    }

    pub fn title(mut self, t: &str) -> Episode {
        self.title = Some(t.to_owned());
        self
    }

    pub fn aired(mut self, date: &str) -> Episode {
        self.air_date = Some(date.to_owned());
        self
    }

    pub fn monitored(mut self, m: bool) -> Episode {
        self.monitored = m;
        self
    }

    pub fn metadata(mut self, m: Value) -> Episode {
        self.metadata = Some(m);
        self
    }
}

fn text(v: Option<&str>) -> String {
    v.map_or_else(
        || "NULL".to_owned(),
        |s| format!("'{}'", s.replace('\'', "''")),
    )
}

fn num<T: ToString>(v: Option<T>) -> String {
    v.map_or_else(|| "NULL".to_owned(), |n| n.to_string())
}

fn boolean(v: Option<bool>) -> String {
    v.map_or_else(
        || "NULL".to_owned(),
        |b| if b { "TRUE" } else { "FALSE" }.to_owned(),
    )
}

fn uuid(v: Option<Uuid>) -> String {
    v.map_or_else(|| "NULL".to_owned(), |u| format!("'{u}'"))
}

pub struct Fixture<'a> {
    pub db: &'a Db,
}

impl Fixture<'_> {
    pub fn new(db: &Db) -> Fixture<'_> {
        Fixture { db }
    }

    async fn exec(&self, sql: &str) {
        execute_all(self.db, &[sql]).await;
    }

    pub async fn insert_library_path(&self, path: &str) -> Uuid {
        self.insert_library_path_of(path, "mixed").await
    }

    /// A library path row of the given type (`movies`, `series`, `mixed`).
    pub async fn insert_library_path_of(&self, path: &str, kind: &str) -> Uuid {
        let id = Uuid::new_v4();
        self.exec(&format!(
            "INSERT INTO library_paths (id, path, type, inserted_at, updated_at) \
             VALUES ('{id}', '{path}', '{kind}', '{TS}', '{TS}')"
        ))
        .await;
        id
    }

    async fn insert_item(&self, kind: &str, item: &Item) -> Uuid {
        let id = item.id.unwrap_or_else(Uuid::new_v4);
        let metadata = item.metadata.as_ref().map(Value::to_string);
        self.exec(&format!(
            "INSERT INTO media_items (id, type, title, original_title, year, monitored, category, \
             content_rating_age, metadata, library_path_id, inserted_at, updated_at) \
             VALUES ('{id}', '{kind}', {}, {}, {}, {}, {}, {}, {}, {}, '{}', '{TS}')",
            text(Some(&item.title)),
            text(item.original_title.as_deref()),
            num(item.year),
            boolean(item.monitored),
            text(item.category.as_deref()),
            num(item.age),
            text(metadata.as_deref()),
            uuid(item.library_path_id),
            item.inserted_at,
        ))
        .await;
        id
    }

    pub async fn insert_movie(&self, item: Item) -> Uuid {
        self.insert_item("movie", &item).await
    }

    pub async fn insert_show(&self, item: Item) -> Uuid {
        self.insert_item("tv_show", &item).await
    }

    /// Episode `number` of season 1 of `show`.
    pub async fn insert_episode(
        &self,
        show: Uuid,
        number: i32,
        air_date: Option<&str>,
        monitored: bool,
    ) -> Uuid {
        let mut ep = Episode::new(1, number).monitored(monitored);
        ep.air_date = air_date.map(str::to_owned);
        self.insert_episode_with(show, &ep).await
    }

    /// An episode of `show` with every field from `ep`.
    pub async fn insert_episode_with(&self, show: Uuid, ep: &Episode) -> Uuid {
        let id = Uuid::new_v4();
        let metadata = ep.metadata.as_ref().map(Value::to_string);
        self.exec(&format!(
            "INSERT INTO episodes (id, media_item_id, season_number, episode_number, title, \
             air_date, metadata, monitored, inserted_at, updated_at) \
             VALUES ('{id}', '{show}', {}, {}, {}, {}, {}, {}, '{TS}', '{TS}')",
            ep.season,
            ep.number,
            text(ep.title.as_deref()),
            text(ep.air_date.as_deref()),
            text(metadata.as_deref()),
            boolean(Some(ep.monitored)),
        ))
        .await;
        id
    }

    async fn insert_file_row(
        &self,
        item: Option<Uuid>,
        episode: Option<Uuid>,
        file: &File,
    ) -> Uuid {
        let id = Uuid::new_v4();
        let trashed = file.trashed.then_some(TS);
        let metadata = file.metadata.as_ref().map(Value::to_string);
        self.exec(&format!(
            "INSERT INTO media_files (id, media_item_id, episode_id, library_path_id, \
             relative_path, resolution, size, trashed_at, extra_kind, bitrate, codec, \
             audio_codec, metadata, inserted_at, updated_at) \
             VALUES ('{id}', {}, {}, {}, '{}', {}, {}, {}, {}, {}, {}, {}, {}, '{}', '{TS}')",
            uuid(item),
            uuid(episode),
            uuid(file.library_path_id),
            file.relative_path.clone().unwrap_or(format!("f/{id}.mkv")),
            text(file.resolution.as_deref()),
            num(file.size),
            text(trashed),
            text(file.extra_kind.as_deref()),
            num(file.bitrate),
            text(file.codec.as_deref()),
            text(file.audio_codec.as_deref()),
            text(metadata.as_deref()),
            file.inserted_at.as_deref().unwrap_or(TS),
        ))
        .await;
        id
    }

    /// A movie's own file (`media_item_id` set, no episode).
    pub async fn insert_movie_file(&self, movie: Uuid, file: File) -> Uuid {
        self.insert_file_row(Some(movie), None, &file).await
    }

    /// An episode file: `episode_id` is the first episode, and every
    /// episode gets a `media_file_episodes` link, as the importer writes it.
    pub async fn insert_episode_file(&self, episodes: &[Uuid], file: File) -> Uuid {
        let id = self
            .insert_file_row(None, episodes.first().copied(), &file)
            .await;
        for episode in episodes {
            self.exec(&format!(
                "INSERT INTO media_file_episodes (id, media_file_id, episode_id, inserted_at, updated_at) \
                 VALUES ('{}', '{id}', '{episode}', '{TS}', '{TS}')",
                Uuid::new_v4()
            ))
            .await;
        }
        id
    }

    /// A file naming `episode` in `media_files.episode_id` only, with no
    /// `media_file_episodes` link (rows written before the link table).
    pub async fn insert_primary_episode_file(&self, episode: Uuid, file: File) -> Uuid {
        self.insert_file_row(None, Some(episode), &file).await
    }

    /// A detected segment of `file`.
    pub async fn insert_segment(
        &self,
        file: Uuid,
        kind: &str,
        start_ms: i32,
        end_ms: i32,
        confidence: f64,
    ) -> Uuid {
        let id = Uuid::new_v4();
        self.exec(&format!(
            "INSERT INTO media_segments (id, media_file_id, type, start_ms, end_ms, source, \
             confidence, inserted_at, updated_at) \
             VALUES ('{id}', '{file}', '{kind}', {start_ms}, {end_ms}, 'chapter', {confidence}, \
             '{TS}', '{TS}')"
        ))
        .await;
        id
    }
}
