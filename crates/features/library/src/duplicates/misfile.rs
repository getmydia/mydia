//! Elixir `Mydia.Library.Misfile`: which of an item's files look filed
//! against the wrong item.
//!
//! A file is a suspect when its name gives a different episode than its
//! row (`wrong_episode`), or when its name does not bind to the item and it
//! sits under a different anchor folder from every file whose name does
//! bind (`unbound`): a stray from another title lives in that title's
//! folder, while a loose featurette sits in the feature's folder. A
//! classified extra (`extra_kind` set) is never a suspect, and neither is a
//! row with no relative path. The scan also applies the strict title rule
//! (`strict_titles: true`): a file whose parsed title covers less than 0.75
//! of every one of the item's names is unbound too.

use std::collections::{HashMap, HashSet};

use mydia_db::types::DbUuid;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _};
use uuid::Uuid;

use super::anchor::anchor_for;
use super::names::{self, Target};
use super::{Duplicates, GroupFile, by_chunks};
use crate::LibraryError;
use crate::entities::{episodes, media_files, media_items};

/// Why a file is a suspect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MisfileReason {
    WrongEpisode,
    Unbound,
}

impl MisfileReason {
    pub fn as_str(self) -> &'static str {
        match self {
            MisfileReason::WrongEpisode => "wrong_episode",
            MisfileReason::Unbound => "unbound",
        }
    }
}

/// `Misfile.classify/4`'s result.
#[derive(Debug)]
pub struct Classified<'a> {
    pub suspects: Vec<(&'a GroupFile, MisfileReason)>,
    /// Some file was considered and none binds: nothing says which is right.
    pub nothing_binds: bool,
}

/// The folder that names the media a file sits under, `None` without a
/// library root (`Misfile.anchor_key/1`).
fn anchor_key(file: &GroupFile) -> Option<String> {
    match (&file.root, file.relative_path()) {
        (Some(_), Some(rel)) => Some(anchor_for(rel).cluster_key),
        _ => None,
    }
}

/// `Misfile.classify/4`. `episode_of` gives the `(season, episode)` of the
/// row a file is attached to, `None` when there is none (movies).
pub fn classify<'a>(
    files: &'a [GroupFile],
    target: &Target,
    episode_of: impl Fn(&GroupFile) -> Option<(i32, i32)>,
    strict_titles: bool,
) -> Classified<'a> {
    let considered: Vec<&GroupFile> = files
        .iter()
        .filter(|f| f.relative_path().is_some() && f.model.extra_kind.is_none())
        .collect();
    let unbound_ids: HashSet<Uuid> = considered
        .iter()
        .filter(|f| {
            let rel = f.relative_path().unwrap_or("");
            names::unbound(rel, target) || (strict_titles && names::title_uncovered(rel, target))
        })
        .map(|f| f.id())
        .collect();
    let bound_anchors: HashSet<Option<String>> = considered
        .iter()
        .filter(|f| !unbound_ids.contains(&f.id()))
        .map(|f| anchor_key(f))
        .collect();
    let suspects = considered
        .iter()
        .filter_map(|f| {
            let rel = f.relative_path().unwrap_or("");
            if let Some((season, episode)) = episode_of(f)
                && names::wrong_episode(rel, season, episode)
            {
                Some((*f, MisfileReason::WrongEpisode))
            } else if unbound_ids.contains(&f.id()) && !bound_anchors.contains(&anchor_key(f)) {
                Some((*f, MisfileReason::Unbound))
            } else {
                None
            }
        })
        .collect();
    Classified {
        suspects,
        nothing_binds: !considered.is_empty() && bound_anchors.is_empty(),
    }
}

/// One item with at least one suspect file (`Misfile.Finding`).
#[derive(Debug, Clone)]
pub struct Finding {
    pub media_item: media_items::Model,
    /// The item's active files.
    pub file_count: usize,
    pub suspects: Vec<(GroupFile, MisfileReason)>,
    pub nothing_binds: bool,
}

/// `Misfile.scan/0` over every movie and show.
pub(crate) async fn scan(dup: &Duplicates) -> Result<Vec<Finding>, LibraryError> {
    findings(dup, None).await
}

/// `Misfile.findings/1`: the findings of `only` (every movie and show when
/// `None`), by title.
pub(crate) async fn findings(
    dup: &Duplicates,
    only: Option<&[Uuid]>,
) -> Result<Vec<Finding>, LibraryError> {
    let lib = dup.library();
    let conn = lib.db.conn();
    let mut files = media_files::Entity::find()
        .filter(media_files::Column::TrashedAt.is_null())
        .all(conn)
        .await?;
    files.sort_by_key(|f| (f.inserted_at, f.id.0));
    let episode_ids: Vec<Uuid> = files
        .iter()
        .filter_map(|f| f.episode_id.map(|e| e.0))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let episodes: HashMap<Uuid, episodes::Model> = by_chunks(&episode_ids, |chunk| {
        episodes::Entity::find()
            .filter(episodes::Column::Id.is_in(chunk))
            .all(conn)
    })
    .await?
    .into_iter()
    .map(|e| (e.id.0, e))
    .collect();
    let mut items_query =
        media_items::Entity::find().filter(media_items::Column::Type.is_in(["movie", "tv_show"]));
    if let Some(only) = only {
        items_query =
            items_query.filter(media_items::Column::Id.is_in(only.iter().copied().map(DbUuid)));
    }
    let items = items_query.all(conn).await?;
    let roots = dup.roots(&files).await?;

    // A TV file carries `episode_id` with `media_item_id` NULL: its item
    // comes through the episode.
    let mut by_item: HashMap<Uuid, Vec<GroupFile>> = HashMap::new();
    for f in files {
        let owner = f.media_item_id.map(|m| m.0).or_else(|| {
            f.episode_id
                .and_then(|e| episodes.get(&e.0))
                .map(|e| e.media_item_id.0)
        });
        if let Some(owner) = owner {
            let root = f.library_path_id.and_then(|l| roots.get(&l.0).cloned());
            by_item
                .entry(owner)
                .or_default()
                .push(GroupFile { model: f, root });
        }
    }

    let mut findings = Vec::new();
    for item in items {
        let Some(item_files) = by_item.remove(&item.id.0) else {
            continue;
        };
        let target = Target::from_item(&item);
        let episode_of = |f: &GroupFile| {
            f.model
                .episode_id
                .and_then(|e| episodes.get(&e.0))
                .map(|e| (e.season_number, e.episode_number))
        };
        let classified = classify(&item_files, &target, episode_of, true);
        if classified.suspects.is_empty() {
            continue;
        }
        let suspects = classified
            .suspects
            .iter()
            .map(|(f, r)| ((*f).clone(), *r))
            .collect();
        findings.push(Finding {
            file_count: item_files.len(),
            suspects,
            nothing_binds: classified.nothing_binds,
            media_item: item,
        });
    }
    findings.sort_by_cached_key(|f| (f.media_item.title.to_lowercase(), f.media_item.id.0));
    Ok(findings)
}
