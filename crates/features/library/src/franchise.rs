//! `Mydia.Media.FranchiseLibrary`: picks the library a movie should default
//! to from where its franchise lives.
//!
//! A movie added from a TMDB collection that already has titles in the
//! library lands beside them. The siblings are local movies whose metadata
//! carries the `collection_id` pointer, plus owned movies among the
//! collection's parts (which the caller fetches from the relay). Only a
//! sibling with an explicit library or existing files votes; the library with
//! the most votes wins and a tie returns `None`.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use mydia_db::dialect::json_number;
use mydia_db::types::UtcSeconds;
use sea_orm::sea_query::{Expr, ExprTrait as _};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, Set,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entities::{media_files, media_items};
use crate::{Library, LibraryError};

fn movie_types() -> [&'static str; 2] {
    ["movies", "mixed"]
}

impl Library {
    /// `Franchises.persist_pointer/3`: writes the TMDB collection a movie
    /// belongs to onto its metadata. Silent: it runs on page views and
    /// during adds. A movie without metadata, or that has it, is left alone.
    pub async fn store_franchise(
        &self,
        item: media_items::Model,
        collection_id: i64,
        collection_name: Option<&str>,
    ) -> Result<(), LibraryError> {
        let Some(raw) = item.metadata.as_deref() else {
            return Ok(());
        };
        let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(raw) else {
            return Ok(());
        };
        if map.get("collection_id").and_then(Value::as_i64) == Some(collection_id) {
            return Ok(());
        }
        map.insert("collection_id".into(), json!(collection_id));
        if let Some(name) = collection_name {
            map.insert("collection_name".into(), json!(name));
        }
        let mut active = item.into_active_model();
        active.metadata = Set(Some(Value::Object(map).to_string()));
        active.updated_at = Set(UtcSeconds::new(self.clock.now()));
        active.update(self.db.conn()).await?;
        Ok(())
    }

    /// Picks the library most of a TMDB collection's siblings live in
    /// (`FranchiseLibrary.library_for_collection/3`). `part_tmdb_ids` are the
    /// TMDB ids of the collection's parts and `collection_name` is its name.
    /// Every failure here is swallowed into `None` by the caller, since an
    /// add must never fail because of this lookup.
    pub async fn franchise_library(
        &self,
        tmdb_id: i32,
        collection_id: i64,
        collection_name: Option<&str>,
        part_tmdb_ids: &[i32],
    ) -> Result<Option<Uuid>, LibraryError> {
        let backend = self.db.backend();
        let collection_cond = json_number(
            backend,
            Expr::col((media_items::Entity, media_items::Column::Metadata)),
            &["collection_id"],
        )
        .eq(collection_id);
        let local = media_items::Entity::find()
            .filter(media_items::Column::Type.eq("movie"))
            .filter(media_items::Column::TmdbId.ne(tmdb_id))
            .filter(collection_cond)
            .all(self.db.conn())
            .await?;
        let remote = if part_tmdb_ids.is_empty() {
            Vec::new()
        } else {
            let ids: Vec<Option<i32>> = part_tmdb_ids.iter().copied().map(Some).collect();
            media_items::Entity::find()
                .filter(media_items::Column::Type.eq("movie"))
                .filter(media_items::Column::TmdbId.is_in(ids))
                .all(self.db.conn())
                .await?
        };

        let mut seen: HashSet<Uuid> = HashSet::new();
        let siblings: Vec<media_items::Model> = local
            .into_iter()
            .chain(remote)
            .filter(|row| seen.insert(row.id.0))
            .collect();

        for sibling in &siblings {
            self.store_franchise(sibling.clone(), collection_id, collection_name)
                .await?;
        }

        let paths = match &self.paths {
            Some(dir) => dir.list().await.unwrap_or_default(),
            None => Vec::new(),
        };
        let allowed = movie_types();
        let mut votes: HashMap<Uuid, usize> = HashMap::new();

        for sibling in &siblings {
            let mut placed = false;
            if let Some(lp) = sibling.library_path_id.map(|v| v.0)
                && let Some(path) = paths.iter().find(|p| p.id == lp.to_string())
                && allowed.contains(&path.r#type.as_str())
            {
                *votes.entry(lp).or_default() += 1;
                placed = true;
            }
            if placed {
                continue;
            }

            if let Some(lp) = self.library_of_files(sibling).await?
                && let Some(path) = paths.iter().find(|p| p.id == lp.to_string())
                && allowed.contains(&path.r#type.as_str())
                && path.monitored
            {
                *votes.entry(lp).or_default() += 1;
            }
        }
        Ok(majority_library(votes))
    }

    /// The library holding most of a movie's files; the most recent file
    /// breaks a tie.
    async fn library_of_files(
        &self,
        item: &media_items::Model,
    ) -> Result<Option<Uuid>, LibraryError> {
        let files = media_files::Entity::find()
            .filter(media_files::Column::MediaItemId.eq(item.id))
            .filter(media_files::Column::TrashedAt.is_null())
            .filter(media_files::Column::LibraryPathId.is_not_null())
            .all(self.db.conn())
            .await?;
        let mut groups: HashMap<Uuid, (usize, DateTime<Utc>)> = HashMap::new();
        for file in files {
            let Some(lp) = file.library_path_id.map(|v| v.0) else {
                continue;
            };
            let inserted: DateTime<Utc> = file.inserted_at.get();
            let entry = groups.entry(lp).or_insert((0, inserted));
            entry.0 += 1;
            if inserted > entry.1 {
                entry.1 = inserted;
            }
        }
        Ok(groups
            .into_iter()
            .max_by(|(id_a, (count_a, time_a)), (id_b, (count_b, time_b))| {
                count_a
                    .cmp(count_b)
                    .then(time_a.cmp(time_b))
                    .then(id_b.cmp(id_a))
            })
            .map(|(id, _)| id))
    }
}

/// The library with the most votes, or `None` on a tie.
fn majority_library(votes: HashMap<Uuid, usize>) -> Option<Uuid> {
    let mut best: Option<(Uuid, usize)> = None;
    let mut tied = false;
    for (id, count) in votes {
        match best {
            None => best = Some((id, count)),
            Some((_, top)) if count > top => {
                best = Some((id, count));
                tied = false;
            }
            Some((_, top)) if count == top => tied = true,
            Some(_) => {}
        }
    }
    if tied { None } else { best.map(|(id, _)| id) }
}
