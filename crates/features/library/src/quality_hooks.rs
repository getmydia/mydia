//! The library's quality-slice hook implementations: the duplicate ranker's
//! `Upgrades.Comparator.score_file/3` scorer and the quality profile usage
//! count/clear backstop.

use std::sync::Arc;

use async_trait::async_trait;
use mydia_db::types::DbUuid;
use mydia_quality::{HdrBase, MediaFileInput, MediaType, QualityDirectory, QualityProfileUsage};
use sea_orm::sea_query::Expr;
use sea_orm::{
    ColumnTrait as _, DatabaseTransaction, EntityTrait as _, PaginatorTrait as _, QueryFilter as _,
};
use uuid::Uuid;

use crate::duplicates::{ProfileScorer, ScoredFile};
use crate::entities::media_items;

/// `Upgrades.Comparator.score_file/3` through the quality slice's
/// [`QualityDirectory::score_file`].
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
        let mut out = Vec::with_capacity(files.len());
        for file in files {
            match self
                .directory
                .score_file(profile_id, &file_input(file), media_type)
                .await
            {
                Ok(Some(result)) => out.push(Some(result.score)),
                // `QualityDirectory::score_file` treats a missing profile row
                // as an error; Elixir's ranker simply sees no scorable profile.
                Ok(None) | Err(mydia_quality::QualityError::ProfileNotFound) => out.push(None),
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(out)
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
