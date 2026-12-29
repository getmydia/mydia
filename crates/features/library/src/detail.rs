//! The media detail page's data: the item, the metadata fields the Elixir
//! show page reads (`MediaLive.Show.Helpers`), its files, and a show's
//! seasons with per-episode availability (`Mydia.Media.EpisodeStatus`).

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use mydia_core::auth::Principal;
use mydia_db::dialect::ScanOrder as _;
use mydia_db::types::DbUuid;
use sea_orm::sea_query::SelectStatement;
use sea_orm::{
    ColumnTrait as _, ConnectionTrait, EntityTrait as _, JoinType, QueryFilter as _,
    QuerySelect as _, QueryTrait as _, RelationDef,
};
use serde::Serialize;
use serde_json::{Map, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::item_settings::{SearchStart, TargetLibrary};
use crate::listing::status::{self, EpisodeCounts};
use crate::listing::{Availability, MediaKind, Status};
use crate::maintenance::dirs;
use crate::storage::is_s3_path;
use crate::{Library, LibraryError, scope};

/// Crew jobs the page lists (`Helpers.get_crew/1`).
const CREW_JOBS: &[&str] = &[
    "Director",
    "Writer",
    "Screenplay",
    "Executive Producer",
    "Producer",
];
/// Crew entries shown.
const CREW: usize = 6;
/// `Helpers.get_cast/2` as the page calls it.
const CAST: usize = 8;

/// A media item with what its detail page shows. Image fields are paths
/// (TMDB paths or full URLs); the client builds the URLs.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryMediaDetail)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent facts about one item"
)]
pub struct MediaDetail {
    pub id: Uuid,
    #[serde(rename = "type")]
    pub kind: MediaKind,
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<i32>,
    pub monitored: bool,
    /// `all` or `none`: whether seasons that do not exist yet arrive
    /// monitored (TV shows).
    pub monitor_new_seasons: Option<String>,
    pub category: Option<String>,
    /// Whether the category was set by hand (automatic reclassification
    /// leaves it alone).
    pub category_override: bool,
    /// The library chosen for future downloads; `null` picks one
    /// automatically.
    pub library_path_id: Option<Uuid>,
    /// Where the next download lands; `null` without a compatible library.
    pub target_library: Option<TargetLibrary>,
    pub quality_profile_id: Option<Uuid>,
    pub quality_profile_name: Option<String>,
    /// The movie's own search start; `null` follows the server.
    pub minimum_availability: Option<String>,
    /// Movies: when automatic search may start.
    pub search_start: Option<SearchStart>,
    /// The audio search prefers: `original` or a language code; `null`
    /// follows the server.
    pub download_audio_language: Option<String>,
    /// The server's choice, in the same form.
    pub default_download_audio_language: String,
    /// The original language's code, when the metadata names one.
    pub original_language: Option<String>,
    /// The metadata provider (`tmdb`, `tvdb`), and whether the item is kept
    /// on it.
    pub metadata_source: Option<String>,
    pub metadata_source_pinned: bool,
    /// The folder holding the item's files.
    pub path: Option<String>,
    pub tmdb_id: Option<i32>,
    pub tvdb_id: Option<i32>,
    /// The item's `imdb_id`, else `metadata.imdb_id`.
    pub imdb_id: Option<String>,
    pub overview: Option<String>,
    /// Genre names (`metadata.genres` holds strings or `{name}` objects).
    pub genres: Vec<String>,
    /// Minutes.
    pub runtime: Option<i64>,
    pub vote_average: Option<f64>,
    pub release_date: Option<NaiveDate>,
    pub first_air_date: Option<NaiveDate>,
    pub content_rating: Option<String>,
    /// The provider's status string (`Returning Series`, `Released`, ...).
    pub status: Option<String>,
    /// The effective poster: `poster_override`, else `metadata.poster_path`.
    pub poster_path: Option<String>,
    /// `poster_path` was chosen by hand and can be reset.
    pub poster_override: bool,
    pub backdrop_path: Option<String>,
    /// The first eight cast members.
    pub cast: Vec<CastMember>,
    /// Up to six directors, writers and producers, without duplicates.
    pub crew: Vec<CrewMember>,
    /// `YouTube` videos with a key.
    pub videos: Vec<Video>,
    /// The listing's availability rules.
    pub availability: Availability,
    /// The item's own files (not its episodes'), trashed ones left out.
    pub files: Vec<MediaFileView>,
    /// TV shows: seasons, newest first. Empty for movies.
    pub seasons: Vec<Season>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryCastMember)]
pub struct CastMember {
    pub name: String,
    pub character: Option<String>,
    pub profile_path: Option<String>,
    pub tmdb_person_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryCrewMember)]
pub struct CrewMember {
    pub name: String,
    pub job: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryVideo)]
pub struct Video {
    /// The `YouTube` video id.
    pub key: String,
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub official: Option<bool>,
}

/// A media file that is not in the trash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryMediaFile)]
pub struct MediaFileView {
    pub id: Uuid,
    /// `MediaFile.display_path/1`: where the file is, or its path in the
    /// library for a file in object storage.
    pub path: Option<String>,
    pub relative_path: Option<String>,
    pub size: Option<i64>,
    pub resolution: Option<String>,
    pub codec: Option<String>,
    pub hdr_format: Option<String>,
    pub audio_codec: Option<String>,
    /// The stored audio tracks, the default first and commentary last; empty
    /// for a file analyzed before streams were stored.
    pub audio_tracks: Vec<AudioTrack>,
    /// Set on extras (trailers, featurettes); `null` on versions.
    pub extra_kind: Option<String>,
    /// What marked the file as an extra (`filename`, `duration`, `manual`).
    pub extra_source: Option<String>,
}

/// One audio stream of a file (`AudioTrackComponents.audio_tracks/1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = LibraryAudioTrack)]
pub struct AudioTrack {
    /// `TrueHD Atmos 7.1`; `null` when neither codec nor channels are known.
    pub label: Option<String>,
    pub language: Option<String>,
    /// Codec, layout, language and title, for a tooltip.
    pub title: String,
    pub commentary: bool,
}

fn is_commentary(stream: &Map<String, Value>) -> bool {
    stream.get("is_commentary").and_then(Value::as_bool) == Some(true)
        || stream
            .get("title")
            .and_then(Value::as_str)
            .is_some_and(|t| t.to_lowercase().contains("commentary"))
}

/// `AudioTrackComponents.audio_track_streams/1` over a file's metadata.
fn audio_tracks(metadata: Option<&str>) -> Vec<AudioTrack> {
    let meta = Meta::parse(metadata);
    let mut streams: Vec<&Map<String, Value>> = meta
        .list("streams")
        .iter()
        .filter_map(Value::as_object)
        .filter(|s| s.get("type").and_then(Value::as_str) == Some("audio"))
        .collect();
    streams.sort_by_key(|s| {
        if is_commentary(s) {
            2
        } else {
            u8::from(s.get("is_default").and_then(Value::as_bool) != Some(true))
        }
    });
    streams
        .into_iter()
        .map(|s| {
            let text = |key: &str| string(s.get(key)).filter(|v| !v.is_empty());
            AudioTrack {
                label: crate::analysis::stream_info::audio_label(s),
                language: text("language"),
                title: [
                    text("codec_long").or_else(|| text("codec")),
                    text("channel_layout"),
                    text("language"),
                    text("title"),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · "),
                commentary: is_commentary(s),
            }
        })
        .collect()
}

/// One season of a show.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibrarySeason)]
pub struct Season {
    pub season_number: i32,
    /// Newest first.
    pub episodes: Vec<EpisodeDetail>,
    /// Episodes with a file.
    pub available: i64,
    pub total: i64,
    /// Bytes of the season's files, each file counted once.
    pub size: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = LibraryEpisode)]
pub struct EpisodeDetail {
    pub id: Uuid,
    pub season_number: i32,
    pub episode_number: i32,
    pub title: Option<String>,
    pub air_date: Option<NaiveDate>,
    pub monitored: bool,
    /// `downloaded`, `tba`, `upcoming`, `downloading` or `missing`.
    pub status: Status,
    pub still_path: Option<String>,
    pub overview: Option<String>,
    pub files: Vec<MediaFileView>,
}

impl MediaFileView {
    fn new(f: media_files::Model, roots: &HashMap<Uuid, String>) -> Self {
        let absolute = f
            .library_path_id
            .and_then(|id| roots.get(&id.0))
            .filter(|root| !is_s3_path(root))
            .zip(f.relative_path.as_deref())
            .map(|(root, relative)| dirs::join_storage(root, relative));
        MediaFileView {
            id: f.id.0,
            path: absolute.or_else(|| f.relative_path.clone()).or(f.path),
            relative_path: f.relative_path,
            size: f.size,
            resolution: f.resolution,
            codec: f.codec,
            hdr_format: f.hdr_format,
            audio_codec: f.audio_codec,
            audio_tracks: audio_tracks(f.metadata.as_deref()),
            extra_kind: f.extra_kind,
            extra_source: f.extra_source,
        }
    }
}

/// A stored metadata JSON object, read leniently: unparseable text is no
/// metadata, like a field of the wrong type is no value.
pub(crate) struct Meta(pub(crate) Map<String, Value>);

impl Meta {
    pub(crate) fn parse(text: Option<&str>) -> Meta {
        match text.and_then(|t| serde_json::from_str(t).ok()) {
            Some(Value::Object(map)) => Meta(map),
            _ => Meta(Map::new()),
        }
    }

    pub(crate) fn raw(&self, key: &str) -> Value {
        self.0.get(key).cloned().unwrap_or(Value::Null)
    }

    pub(crate) fn str(&self, key: &str) -> Option<String> {
        string(self.0.get(key))
    }

    /// A non-empty string (Elixir's `present/1`).
    pub(crate) fn present(&self, key: &str) -> Option<String> {
        self.str(key).filter(|s| !s.is_empty())
    }

    pub(crate) fn date(&self, key: &str) -> Option<NaiveDate> {
        self.0
            .get(key)
            .and_then(Value::as_str)
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
    }

    pub(crate) fn list(&self, key: &str) -> &[Value] {
        self.0
            .get(key)
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }
}

fn string(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_owned)
}

/// The item's effective poster (Elixir `Posters.effective_path/1`): a
/// non-empty `poster_override`, else a non-empty `metadata.poster_path`.
pub(crate) fn effective_poster(item: &media_items::Model, meta: &Meta) -> Option<String> {
    item.poster_override
        .clone()
        .filter(|p| !p.is_empty())
        .or_else(|| meta.present("poster_path"))
}

pub(crate) fn genres(meta: &Meta) -> Vec<String> {
    genre_names(meta.list("genres"))
}

/// The names in a stored `metadata.genres` list: strings or `{name}` objects.
pub(crate) fn genre_names(genres: &[Value]) -> Vec<String> {
    genres
        .iter()
        .filter_map(|g| match g {
            Value::String(name) => Some(name.clone()),
            Value::Object(o) => string(o.get("name")),
            _ => None,
        })
        .collect()
}

fn cast(meta: &Meta) -> Vec<CastMember> {
    meta.list("cast")
        .iter()
        .filter_map(Value::as_object)
        .take(CAST)
        .map(|m| CastMember {
            name: string(m.get("name")).unwrap_or_default(),
            character: string(m.get("character")),
            profile_path: string(m.get("profile_path")),
            tmdb_person_id: m.get("tmdb_person_id").and_then(Value::as_i64),
        })
        .collect()
}

fn crew(meta: &Meta) -> Vec<CrewMember> {
    let mut seen = HashSet::new();
    meta.list("crew")
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|m| Some((string(m.get("name"))?, string(m.get("job"))?)))
        .filter(|(_, job)| CREW_JOBS.contains(&job.as_str()))
        .filter(|member| seen.insert(member.clone()))
        .take(CREW)
        .map(|(name, job)| CrewMember { name, job })
        .collect()
}

/// `Video.youtube_videos/1`: site `YouTube` and a non-empty key.
fn videos(meta: &Meta) -> Vec<Video> {
    meta.list("videos")
        .iter()
        .filter_map(Value::as_object)
        .filter(|v| v.get("site").and_then(Value::as_str) == Some("YouTube"))
        .filter_map(|v| {
            let key = string(v.get("key")).filter(|k| !k.is_empty())?;
            Some(Video {
                key,
                name: string(v.get("name")),
                kind: string(v.get("type")),
                official: v.get("official").and_then(Value::as_bool),
            })
        })
        .collect()
}

/// `EpisodeStatus.get_episode_status_with_downloads/1`: files, then no air
/// date, then not aired yet, then a download in flight.
fn episode_status(
    has_files: bool,
    air_date: Option<NaiveDate>,
    in_flight: bool,
    today: NaiveDate,
) -> Status {
    match air_date {
        _ if has_files => Status::Downloaded,
        None => Status::Tba,
        Some(d) if d > today => Status::Upcoming,
        Some(_) if in_flight => Status::Downloading,
        Some(_) => Status::Missing,
    }
}

/// A file's library and path in it.
type FileAt = (Option<DbUuid>, Option<String>);

/// The folder of a stored relative path; empty at the root.
fn parent(path: &str) -> &str {
    path.trim_matches('/')
        .rsplit_once('/')
        .map_or("", |(dir, _)| dir)
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn link_to_episode() -> RelationDef {
    media_file_episodes::Entity::belongs_to(episodes::Entity)
        .from(media_file_episodes::Column::EpisodeId)
        .to(episodes::Column::Id)
        .into()
}

/// The ids of `show`'s episodes.
fn episode_ids(show: Uuid) -> SelectStatement {
    episodes::Entity::find()
        .select_only()
        .column(episodes::Column::Id)
        .filter(episodes::Column::MediaItemId.eq(DbUuid(show)))
        .into_query()
}

/// Per episode of `show`, its files that are not in the trash (extras
/// included, as Elixir's show page preloads `MediaFile.active()`), through
/// `media_file_episodes`, ordered by file id.
pub(crate) async fn episode_files<C: ConnectionTrait>(
    conn: &C,
    show: Uuid,
) -> Result<HashMap<Uuid, Vec<media_files::Model>>, mydia_db::DbError> {
    let links: Vec<(DbUuid, DbUuid)> = media_file_episodes::Entity::find()
        .select_only()
        .column(media_file_episodes::Column::EpisodeId)
        .column(media_file_episodes::Column::MediaFileId)
        .join(JoinType::InnerJoin, link_to_episode())
        .filter(episodes::Column::MediaItemId.eq(DbUuid(show)))
        .into_tuple()
        .all(conn)
        .await?;
    let linked = media_file_episodes::Entity::find()
        .select_only()
        .column(media_file_episodes::Column::MediaFileId)
        .filter(media_file_episodes::Column::EpisodeId.in_subquery(episode_ids(show)))
        .into_query();
    let files: HashMap<Uuid, media_files::Model> = media_files::Entity::find()
        .filter(media_files::Column::Id.in_subquery(linked))
        .filter(media_files::Column::TrashedAt.is_null())
        .all(conn)
        .await?
        .into_iter()
        .map(|f| (f.id.0, f))
        .collect();
    let mut out: HashMap<Uuid, Vec<media_files::Model>> = HashMap::new();
    for (episode, file) in links {
        if let Some(f) = files.get(&file.0) {
            out.entry(episode.0).or_default().push(f.clone());
        }
    }
    for list in out.values_mut() {
        list.sort_by_key(|f| f.id.0);
    }
    Ok(out)
}

impl Library {
    /// The item `id` as `p` may see it, or `NotFound`.
    pub(crate) async fn visible_item(
        &self,
        p: &Principal,
        id: Uuid,
    ) -> Result<media_items::Model, LibraryError> {
        scope::restrict(media_items::Entity::find_by_id(DbUuid(id)), p)
            .one(self.db.conn())
            .await?
            .ok_or(LibraryError::NotFound)
    }

    /// The detail page for item `id`; `NotFound` when it does not exist or
    /// `p`'s restrictions hide it.
    pub async fn detail(&self, p: &Principal, id: Uuid) -> Result<MediaDetail, LibraryError> {
        let item = self.visible_item(p, id).await?;
        let today = p.today(self.clock.now());
        let meta = Meta::parse(item.metadata.as_deref());
        let is_show = item.r#type == "tv_show";
        let monitored = item.monitored.unwrap_or(false);

        let own: Vec<media_files::Model> = media_files::Entity::find()
            .filter(media_files::Column::MediaItemId.eq(DbUuid(id)))
            .filter(media_files::Column::TrashedAt.is_null())
            .order_by_stored(
                self.db.backend(),
                media_files::Entity,
                media_files::Column::InsertedAt,
                media_files::Column::Id,
            )
            .all(self.db.conn())
            .await?;
        let active = self.active_downloads(&[id]).await?;

        let mut first_file = own
            .first()
            .map(|f| (f.library_path_id, f.relative_path.clone()));
        let (availability, seasons) = if is_show {
            let (all, mon, seasons, first) = self.seasons(id, today, &active.episodes).await?;
            first_file = first_file.or(first);
            (status::for_series(all, mon, monitored).0, seasons)
        } else {
            let versions = count(own.iter().filter(|f| f.extra_kind.is_none()).count());
            let availability = status::for_movie(
                versions,
                active.items.contains(&id),
                meta.date("release_date"),
                monitored,
                today,
            );
            (availability, Vec::new())
        };

        let path = match first_file {
            Some((library, Some(relative))) => {
                self.media_folder(library, &relative, is_show).await?
            }
            _ => None,
        };

        let roots = self.roots_of(&own).await?;

        Ok(MediaDetail {
            id,
            target_library: self.target_library(&item).await?,
            quality_profile_name: self.quality_profile_name(&item).await?,
            minimum_availability: item.minimum_availability.clone(),
            search_start: self.search_start(&item, today),
            download_audio_language: item.download_audio_language.clone(),
            default_download_audio_language: self.server_language(),
            original_language: mydia_quality::languages::canonical(
                meta.str("original_language").as_deref(),
            ),
            metadata_source: item.metadata_source.clone(),
            metadata_source_pinned: item.metadata_source_pinned,
            path,
            kind: if is_show {
                MediaKind::TvShow
            } else {
                MediaKind::Movie
            },
            original_title: item.original_title.clone(),
            year: item.year,
            monitored,
            monitor_new_seasons: item.monitor_new_seasons.clone(),
            category: item.category.clone(),
            category_override: item.category_override,
            library_path_id: item.library_path_id.map(|u| u.0),
            quality_profile_id: item.quality_profile_id.map(|u| u.0),
            tmdb_id: item.tmdb_id,
            tvdb_id: item.tvdb_id,
            imdb_id: item.imdb_id.clone().or_else(|| meta.present("imdb_id")),
            overview: meta.str("overview"),
            genres: genres(&meta),
            runtime: meta.0.get("runtime").and_then(Value::as_i64),
            vote_average: meta.0.get("vote_average").and_then(Value::as_f64),
            release_date: meta.date("release_date"),
            first_air_date: meta.date("first_air_date"),
            content_rating: meta.str("content_rating"),
            status: meta.str("status"),
            poster_path: effective_poster(&item, &meta),
            poster_override: item.poster_override.is_some(),
            backdrop_path: meta.present("backdrop_path"),
            cast: cast(&meta),
            crew: crew(&meta),
            videos: videos(&meta),
            availability,
            files: own
                .into_iter()
                .map(|f| MediaFileView::new(f, &roots))
                .collect(),
            seasons,
            inserted_at: item.inserted_at.get(),
            updated_at: item.updated_at.get(),
            title: item.title,
        })
    }

    /// The roots of the libraries `files` are in.
    async fn roots_of(
        &self,
        files: impl IntoIterator<Item = &media_files::Model>,
    ) -> Result<HashMap<Uuid, String>, LibraryError> {
        let libraries: HashSet<Uuid> = files
            .into_iter()
            .filter_map(|f| f.library_path_id.map(|id| id.0))
            .collect();
        self.library_roots(&libraries.into_iter().collect::<Vec<_>>())
            .await
    }

    /// A show's seasons, newest first, with the listing's episode counts
    /// over every episode and the monitored ones. `downloading` is the
    /// listing hook's set of episodes with an active download.
    async fn seasons(
        &self,
        id: Uuid,
        today: NaiveDate,
        downloading: &HashSet<Uuid>,
    ) -> Result<(EpisodeCounts, EpisodeCounts, Vec<Season>, Option<FileAt>), LibraryError> {
        let eps = episodes::Entity::find()
            .filter(episodes::Column::MediaItemId.eq(DbUuid(id)))
            .all(self.db.conn())
            .await?;
        let mut files = episode_files(self.db.conn(), id).await?;
        let roots = self.roots_of(files.values().flatten()).await?;
        // Only aired episodes without files can show as downloading.
        let candidates: Vec<Uuid> = eps
            .iter()
            .filter(|e| !files.contains_key(&e.id.0))
            .filter(|e| e.air_date.is_some_and(|d| d.0 <= today))
            .map(|e| e.id.0)
            .collect();
        let in_flight = self.in_flight_episodes(&candidates).await?;

        let mut all = EpisodeCounts::default();
        let mut mon = EpisodeCounts::default();
        let mut by_season: BTreeMap<i32, Vec<EpisodeDetail>> = BTreeMap::new();
        let mut sizes: BTreeMap<i32, (HashSet<Uuid>, i64)> = BTreeMap::new();
        let mut first: Option<((i32, i32), FileAt)> = None;
        for e in eps {
            let ep_files = files.remove(&e.id.0).unwrap_or_default();
            let at = (e.season_number, e.episode_number);
            if let Some(f) = ep_files.first()
                && first.as_ref().is_none_or(|(seen, _)| at < *seen)
            {
                first = Some((at, (f.library_path_id, f.relative_path.clone())));
            }
            let air_date = e.air_date.map(|d| d.0);
            let has_version = ep_files.iter().any(|f| f.extra_kind.is_none());
            let expected = air_date.is_some_and(|d| d <= today) || has_version;
            let add = |c: &mut EpisodeCounts| {
                c.total += 1;
                c.expected += i64::from(expected);
                c.downloaded += i64::from(has_version);
                c.downloading += i64::from(downloading.contains(&e.id.0));
            };
            add(&mut all);
            if e.monitored == Some(true) {
                add(&mut mon);
            }
            let (seen, size) = sizes.entry(e.season_number).or_default();
            for f in &ep_files {
                if seen.insert(f.id.0) {
                    *size += f.size.unwrap_or(0);
                }
            }
            let em = Meta::parse(e.metadata.as_deref());
            let status = episode_status(
                !ep_files.is_empty(),
                air_date,
                in_flight.contains(&e.id.0),
                today,
            );
            by_season
                .entry(e.season_number)
                .or_default()
                .push(EpisodeDetail {
                    id: e.id.0,
                    season_number: e.season_number,
                    episode_number: e.episode_number,
                    title: e.title,
                    air_date,
                    monitored: e.monitored.unwrap_or(false),
                    status,
                    still_path: em.str("still_path"),
                    overview: em.str("overview"),
                    files: ep_files
                        .into_iter()
                        .map(|f| MediaFileView::new(f, &roots))
                        .collect(),
                });
        }
        let seasons = by_season
            .into_iter()
            .rev()
            .map(|(season_number, mut episodes)| {
                episodes.sort_by_key(|e| std::cmp::Reverse(e.episode_number));
                let available = count(
                    episodes
                        .iter()
                        .filter(|e| e.status == Status::Downloaded)
                        .count(),
                );
                Season {
                    season_number,
                    total: count(episodes.len()),
                    available,
                    size: sizes.get(&season_number).map_or(0, |s| s.1),
                    episodes,
                }
            })
            .collect();
        Ok((all, mon, seasons, first.map(|(_, file)| file)))
    }

    /// `Helpers.get_media_path/1`: the folder of the item's first file, or
    /// for a show the folder above its season folder.
    async fn media_folder(
        &self,
        library: Option<DbUuid>,
        relative: &str,
        is_show: bool,
    ) -> Result<Option<String>, LibraryError> {
        let mut folder = parent(relative);
        if is_show {
            folder = parent(folder);
        }
        let root = match (library, &self.paths) {
            (Some(id), Some(hook)) => hook
                .roots(&[id.0])
                .await
                .map_err(LibraryError::LibraryPaths)?
                .remove(&id.0),
            _ => None,
        };
        Ok(match root {
            Some(root) if folder.is_empty() => Some(root),
            Some(root) => Some(format!("{}/{folder}", root.trim_end_matches('/'))),
            None => Some(folder.to_owned()).filter(|f| !f.is_empty()),
        })
    }

    async fn in_flight_episodes(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, LibraryError> {
        match &self.activity {
            Some(hook) if !ids.is_empty() => hook
                .in_flight_episodes(ids)
                .await
                .map_err(LibraryError::DownloadActivity),
            _ => Ok(HashSet::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap_or_default()
    }

    #[test]
    fn episode_status_priority() {
        let today = d("2026-06-15");
        assert_eq!(episode_status(true, None, true, today), Status::Downloaded);
        assert_eq!(episode_status(false, None, true, today), Status::Tba);
        assert_eq!(
            episode_status(false, Some(d("2026-06-16")), true, today),
            Status::Upcoming
        );
        assert_eq!(
            episode_status(false, Some(d("2026-06-15")), true, today),
            Status::Downloading
        );
        assert_eq!(
            episode_status(false, Some(d("2026-06-15")), false, today),
            Status::Missing
        );
    }
}
