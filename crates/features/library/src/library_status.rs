//! `Media.library_status_for_tmdb_ids/3` (and its TVDB twin): which provider
//! ids of one type the caller's library already holds, for the discover page
//! and other catalogue views.

use mydia_core::auth::Principal;
use sea_orm::{ColumnTrait as _, Condition, EntityTrait as _, QueryFilter as _, QuerySelect as _};
use uuid::Uuid;

use crate::entities::media_items;
use crate::{Library, LibraryError, scope};

/// A library item matching a provider id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryStatus {
    pub id: Uuid,
    pub tmdb_id: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub monitored: bool,
}

impl Library {
    /// The items of `kind` (`movie` or `tv_show`) visible to `p` with one of
    /// `tmdb_ids` or one of `tvdb_ids`. A row of the other type sharing an
    /// id is not a match.
    #[expect(clippy::similar_names, reason = "TMDB and TVDB ids")]
    pub async fn library_status(
        &self,
        p: &Principal,
        kind: &str,
        tmdb_ids: &[i64],
        tvdb_ids: &[i64],
    ) -> Result<Vec<LibraryStatus>, LibraryError> {
        let narrow = |ids: &[i64]| -> Vec<i32> {
            ids.iter()
                .filter_map(|id| i32::try_from(*id).ok())
                .collect()
        };
        let (tmdb, tvdb) = (narrow(tmdb_ids), narrow(tvdb_ids));
        if tmdb.is_empty() && tvdb.is_empty() {
            return Ok(Vec::new());
        }
        let mut any = Condition::any();
        if !tmdb.is_empty() {
            any = any.add(media_items::Column::TmdbId.is_in(tmdb));
        }
        if !tvdb.is_empty() {
            any = any.add(media_items::Column::TvdbId.is_in(tvdb));
        }
        let rows = scope::restrict(media_items::Entity::find(), p)
            .filter(media_items::Column::Type.eq(kind))
            .filter(any)
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .map(|m| LibraryStatus {
                id: m.id.0,
                tmdb_id: m.tmdb_id.map(i64::from),
                tvdb_id: m.tvdb_id.map(i64::from),
                monitored: m.monitored.unwrap_or(true),
            })
            .collect())
    }

    /// Every provider key the whole library holds, as `(type, provider,
    /// id)` with provider `tmdb` or `tvdb`: the keys of
    /// `Media.get_library_status_map(Scope.system())`. Unrestricted on
    /// purpose; a title the caller may not see is still owned.
    pub async fn owned_provider_keys(
        &self,
    ) -> Result<Vec<(String, &'static str, i32)>, LibraryError> {
        let rows = media_items::Entity::find()
            .filter(
                Condition::any()
                    .add(media_items::Column::TmdbId.is_not_null())
                    .add(media_items::Column::TvdbId.is_not_null()),
            )
            .select_only()
            .columns([
                media_items::Column::Type,
                media_items::Column::TmdbId,
                media_items::Column::TvdbId,
            ])
            .into_tuple::<(String, Option<i32>, Option<i32>)>()
            .all(self.db.conn())
            .await?;
        let mut keys = Vec::with_capacity(rows.len() * 2);
        for (kind, tmdb, tvdb) in rows {
            if let Some(id) = tmdb {
                keys.push((kind.clone(), "tmdb", id));
            }
            if let Some(id) = tvdb {
                keys.push((kind, "tvdb", id));
            }
        }
        Ok(keys)
    }
}
