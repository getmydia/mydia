//! The library's quality-slice hook implementations: the duplicate ranker's
//! `Upgrades.Comparator.score_file/3` scorer and the quality profile usage
//! count/clear backstop, and the files the quality guide reads.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use mydia_db::Db;
use mydia_db::types::DbUuid;
use mydia_quality::guide::matching::LibraryFile;
use mydia_quality::hooks::QualityLibrary;
use mydia_quality::{HdrBase, MediaFileInput, MediaType, QualityDirectory, QualityProfileUsage};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait as _, DatabaseTransaction, DbErr, EntityTrait as _, PaginatorTrait as _,
    QueryFilter as _, QueryOrder as _, QuerySelect as _,
};
use uuid::Uuid;

use crate::duplicates::{ProfileScorer, ScoredFile};
use crate::entities::{episodes, media_file_episodes, media_files, media_items};
use crate::upgrades::files::media_file_input;

/// `Upgrades.Comparator.score_file/3` through the quality slice's
/// comparator.
pub(crate) struct QualityProfileScorer {
    pub(crate) directory: Arc<dyn QualityDirectory>,
}

fn hdr_base(value: Option<&str>) -> Option<HdrBase> {
    match value {
        Some("hdr10") => Some(HdrBase::Hdr10),
        Some("hdr10_plus") => Some(HdrBase::Hdr10Plus),
        Some("hlg") => Some(HdrBase::Hlg),
        _ => None,
    }
}

fn file_input(file: &ScoredFile) -> MediaFileInput {
    MediaFileInput {
        resolution: file.resolution.clone(),
        codec: file.codec.clone(),
        audio_codec: file.audio_codec.clone(),
        audio_codec_raw: file.audio_codec_raw.clone(),
        hdr_format: hdr_base(file.hdr_format.as_deref()),
        dolby_vision_profile: file
            .dolby_vision_profile
            .and_then(|p| u32::try_from(p).ok()),
        dolby_vision_bl_compat_id: file
            .dolby_vision_bl_compat_id
            .and_then(|p| u32::try_from(p).ok()),
        source_metadata: file.source.clone(),
        relative_path: file.relative_path.clone(),
        size_bytes: file.size.and_then(|s| u64::try_from(s).ok()),
        analyzed: file.analyzed,
        audio_languages: file.audio_languages.clone(),
    }
}

#[async_trait]
impl ProfileScorer for QualityProfileScorer {
    async fn score(
        &self,
        profile_id: Uuid,
        media_type: &str,
        files: &[ScoredFile],
    ) -> Result<Vec<Option<f64>>, String> {
        let media_type = match media_type {
            "episode" => MediaType::Episode,
            _ => MediaType::Movie,
        };
        // One profile read for the group; a deleted profile scores nothing.
        let profile = match self.directory.get_profile(profile_id).await {
            Ok(Some(profile)) => profile,
            Ok(None) | Err(mydia_quality::QualityError::ProfileNotFound) => {
                return Ok(vec![None; files.len()]);
            }
            Err(error) => return Err(error.to_string()),
        };
        let comparator = profile.as_comparator();
        Ok(files
            .iter()
            .map(|file| mydia_quality::score_file(&file_input(file), &comparator, media_type))
            .collect())
    }
}

/// `Mydia.Settings.QualityProfiles`' media-item usage queries.
pub(crate) struct LibraryQualityUsage;

#[async_trait]
impl QualityProfileUsage for LibraryQualityUsage {
    async fn count_media_items(
        &self,
        txn: &DatabaseTransaction,
        profile_id: Uuid,
    ) -> Result<u64, String> {
        media_items::Entity::find()
            .filter(media_items::Column::QualityProfileId.eq(DbUuid(profile_id)))
            .count(txn)
            .await
            .map_err(|e| e.to_string())
    }

    async fn clear_profile_usage(
        &self,
        txn: &DatabaseTransaction,
        profile_id: Uuid,
    ) -> Result<(), String> {
        media_items::Entity::update_many()
            .col_expr(
                media_items::Column::QualityProfileId,
                Expr::value(Option::<DbUuid>::None),
            )
            .filter(media_items::Column::QualityProfileId.eq(DbUuid(profile_id)))
            .exec(txn)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// Files read at a time: a row carries the file's whole analysis.
const PAGE: u64 = 1000;

/// The library as the quality guide reads it.
pub(crate) struct GuideLibrary {
    pub(crate) db: Db,
}

/// What a file belongs to.
struct Subject {
    id: Uuid,
    item: Uuid,
    media_type: MediaType,
}

impl GuideLibrary {
    async fn titles(&self) -> Result<HashMap<Uuid, String>, DbErr> {
        let rows: Vec<(DbUuid, String)> = media_items::Entity::find()
            .select_only()
            .column(media_items::Column::Id)
            .column(media_items::Column::Title)
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(rows.into_iter().map(|(id, title)| (id.0, title)).collect())
    }

    /// The show of every episode.
    async fn shows(&self) -> Result<HashMap<Uuid, Uuid>, DbErr> {
        let rows: Vec<(DbUuid, DbUuid)> = episodes::Entity::find()
            .select_only()
            .column(episodes::Column::Id)
            .column(episodes::Column::MediaItemId)
            .into_tuple()
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .map(|(episode, show)| (episode.0, show.0))
            .collect())
    }

    /// The episodes each file is linked to.
    async fn linked_episodes(&self) -> Result<HashMap<Uuid, Vec<Uuid>>, DbErr> {
        let links: Vec<(DbUuid, DbUuid)> = media_file_episodes::Entity::find()
            .select_only()
            .column(media_file_episodes::Column::MediaFileId)
            .column(media_file_episodes::Column::EpisodeId)
            .into_tuple()
            .all(self.db.conn())
            .await?;
        let mut out: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
        for (file, episode) in links {
            out.entry(file.0).or_default().push(episode.0);
        }
        Ok(out)
    }

    async fn read_files(&self) -> Result<Vec<LibraryFile>, DbErr> {
        let titles = self.titles().await?;
        let shows = self.shows().await?;
        let mut linked = self.linked_episodes().await?;
        let mut out = Vec::new();
        let mut after: Option<DbUuid> = None;
        loop {
            let mut query = media_files::Entity::find()
                .filter(media_files::Column::TrashedAt.is_null())
                .filter(media_files::Column::ExtraKind.is_null())
                .order_by_asc(media_files::Column::Id)
                .limit(PAGE);
            if let Some(after) = after {
                query = query.filter(media_files::Column::Id.gt(after));
            }
            let page = query.all(self.db.conn()).await?;
            let Some(last) = page.last() else {
                return Ok(out);
            };
            after = Some(last.id);
            for row in &page {
                // A file from before the link table names its episode itself.
                let episodes = linked
                    .remove(&row.id.0)
                    .or_else(|| row.episode_id.map(|episode| vec![episode.0]));
                let subjects: Vec<Subject> = match (episodes, row.media_item_id) {
                    (Some(episodes), _) => episodes
                        .into_iter()
                        .filter_map(|episode| {
                            shows.get(&episode).map(|show| Subject {
                                id: episode,
                                item: *show,
                                media_type: MediaType::Episode,
                            })
                        })
                        .collect(),
                    (None, Some(movie)) => vec![Subject {
                        id: movie.0,
                        item: movie.0,
                        media_type: MediaType::Movie,
                    }],
                    (None, None) => continue,
                };
                let input = media_file_input(row);
                for subject in subjects {
                    out.push(LibraryFile {
                        subject: subject.id,
                        item: subject.item,
                        title: titles.get(&subject.item).cloned().unwrap_or_default(),
                        media_type: subject.media_type,
                        input: input.clone(),
                    });
                }
            }
        }
    }
}

#[async_trait]
impl QualityLibrary for GuideLibrary {
    async fn files(&self) -> Result<Vec<LibraryFile>, String> {
        self.read_files().await.map_err(|error| error.to_string())
    }

    async fn titles_with_other_profile(&self, profile_id: Option<Uuid>) -> Result<u64, String> {
        let mut query =
            media_items::Entity::find().filter(media_items::Column::QualityProfileId.is_not_null());
        if let Some(profile_id) = profile_id {
            query = query.filter(media_items::Column::QualityProfileId.ne(DbUuid(profile_id)));
        }
        query
            .count(self.db.conn())
            .await
            .map_err(|error| error.to_string())
    }

    async fn follow_default_profile(&self, txn: &DatabaseTransaction) -> Result<u64, String> {
        media_items::Entity::update_many()
            .col_expr(
                media_items::Column::QualityProfileId,
                Expr::value(Option::<DbUuid>::None),
            )
            .filter(media_items::Column::QualityProfileId.is_not_null())
            .exec(txn)
            .await
            .map(|result| result.rows_affected)
            .map_err(|error| error.to_string())
    }
}
