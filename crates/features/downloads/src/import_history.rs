//! The record of past imports. A `downloads` row is both a live queue entry and
//! the only record that a release was imported, so the row of an import outlives
//! its torrent: `client_removed_at` says that the torrent left its client.

use std::collections::{BTreeSet, HashMap, HashSet};

use mydia_core::auth::Principal;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_http::AppState;
use sea_orm::{ColumnTrait as _, EntityTrait as _, QueryFilter as _, QuerySelect as _, Set};
use serde_json::Value;
use uuid::Uuid;

use crate::entities::downloads;
use crate::error::DownloadsError;
use crate::history::{basic_view, enrich_torrent, imported_seeding};
use crate::import_jobs::clear_import_failure;
use crate::model::{ClientConfig, DownloadStatus, DownloadView};
use crate::service::{CachedClientStatuses, Downloads};
use crate::titles::{Target, Titles, attach_titles};

/// Entries per page.
pub const PAGE_SIZE: usize = 50;

/// Bounded `IN` lists, under both backends' bind-parameter ceilings.
const ID_CHUNK: usize = 500;

/// Download metadata: the id a torrent had in its client before its record let
/// go of it (`download_client_id` is unique per client).
pub(crate) const PAST_CLIENT_ID: &str = "past_client_id";

/// What the history is asked for.
#[derive(Debug, Clone, Default)]
pub(crate) struct HistoryQuery {
    /// Part of the library title or of the release name.
    pub search: Option<String>,
    pub client: Option<String>,
    pub offset: usize,
}

/// One page of past imports, newest first.
#[derive(Debug, Default)]
pub(crate) struct HistoryPage {
    pub entries: Vec<DownloadView>,
    pub has_more: bool,
    /// Every client an import came from, whatever the query.
    pub clients: Vec<String>,
}

/// A row as the search and the order need it.
type Entry = (
    DbUuid,
    String,
    Option<DbUuid>,
    Option<DbUuid>,
    Option<String>,
    Option<UtcSeconds>,
);

/// Whether some of the files are still to be matched by hand.
fn unresolved(row: &downloads::Model) -> bool {
    row.match_status.as_deref() == Some("unresolved_files")
}

/// Whether an import still asks something of the operator, or is being removed.
pub(crate) fn needs_attention(row: &downloads::Model) -> bool {
    row.import_failed_at.is_some()
        || unresolved(row)
        || row.removal_error.is_some()
        || row.removal_requested_at.is_some()
}

/// Whether `row` is an import with nothing left to do whose torrent is in no
/// client, which only the history lists.
pub(crate) fn finished(row: &downloads::Model, view: &DownloadView) -> bool {
    row.imported_at.is_some()
        && !needs_attention(row)
        && match view.in_client {
            Some(in_client) => !in_client,
            None => row.client_removed_at.is_some(),
        }
}

/// Lets go of the torrent of an imported row and of whatever failed since, so
/// that only the record is left. Another download may then hold the torrent.
pub(crate) fn keep_record(
    row: &downloads::Model,
    active: &mut downloads::ActiveModel,
    now: UtcSeconds,
) {
    if let Some(client_id) = &row.download_client_id {
        let mut metadata = crate::blacklist::download_metadata(row);
        if let Some(object) = metadata.as_object_mut() {
            object.insert(PAST_CLIENT_ID.to_owned(), Value::String(client_id.clone()));
            active.metadata = Set(Some(metadata.to_string()));
        }
        active.download_client_id = Set(None);
    }
    if row.client_removed_at.is_none() {
        active.client_removed_at = Set(Some(now));
    }
    clear_import_failure(active);
    clear_removal(active);
    active.match_status = Set(None);
}

fn clear_removal(active: &mut downloads::ActiveModel) {
    active.removal_requested_at = Set(None);
    active.removal_kind = Set(None);
    active.removal_delete_files = Set(false);
    active.removal_error = Set(None);
}

/// The torrent of `row` in its client's last answer. An answer from before the
/// torrent left does not count.
fn cached_torrent<'a>(
    row: &downloads::Model,
    cached: &'a CachedClientStatuses,
) -> Option<&'a DownloadStatus> {
    let left_since = row
        .client_removed_at
        .as_ref()
        .is_some_and(|left| cached.fetched_at <= left.get());
    if left_since {
        return None;
    }
    cached.torrents.get(row.download_client_id.as_deref()?)
}

/// `row` with what its client last said, without asking it. `in_client` is
/// `None` while that is not known.
fn recorded_view(
    row: &downloads::Model,
    configs: &[ClientConfig],
    cached: &HashMap<String, CachedClientStatuses>,
) -> DownloadView {
    let config = configs
        .iter()
        .find(|config| row.download_client.as_ref() == Some(&config.name));
    let answer = row
        .download_client
        .as_ref()
        .filter(|_| config.is_some_and(|config| config.enabled))
        .and_then(|name| cached.get(name));
    let mut view = if let Some((answer, torrent)) =
        answer.and_then(|answer| Some((answer, cached_torrent(row, answer)?)))
    {
        let mut view = enrich_torrent(row, &crate::blacklist::download_metadata(row), torrent);
        view.status_as_of = Some(answer.fetched_at);
        crate::observed_upload::overlay_view(&mut view);
        view
    } else {
        let mut view = basic_view(row);
        let imported_before = |answer: &CachedClientStatuses| {
            row.imported_at
                .as_ref()
                .is_some_and(|imported| imported.get() < answer.fetched_at)
        };
        view.in_client = (row.client_removed_at.is_some()
            || row.download_client_id.is_none()
            || answer.is_some_and(imported_before))
        .then_some(false);
        view
    };
    view.client_config_state = row.download_client.is_some().then(|| {
        match config {
            Some(config) if config.enabled => "present",
            Some(_) => "disabled",
            None => "removed",
        }
        .to_owned()
    });
    view.imported_seeding = config.and_then(|config| imported_seeding(&view, config));
    view
}

/// One page of the imports `query` asks for. Reads the database and the
/// clients' last answers only.
pub(crate) async fn page(
    state: &AppState,
    principal: &Principal,
    query: &HistoryQuery,
) -> Result<HistoryPage, DownloadsError> {
    let downloads = Downloads::from_state(state);
    let mut entries: Vec<Entry> = downloads::Entity::find()
        .select_only()
        .columns([
            downloads::Column::Id,
            downloads::Column::Title,
            downloads::Column::MediaItemId,
            downloads::Column::EpisodeId,
            downloads::Column::DownloadClient,
            downloads::Column::ImportedAt,
        ])
        .filter(downloads::Column::ImportedAt.is_not_null())
        .into_tuple()
        .all(downloads.db.conn())
        .await?;
    let clients: BTreeSet<String> = entries.iter().filter_map(|row| row.4.clone()).collect();
    if let Some(client) = &query.client {
        entries.retain(|row| row.4.as_ref() == Some(client));
    }
    let search = query.search.as_deref().unwrap_or_default().trim();
    if !search.is_empty() {
        let search = search.to_lowercase();
        let targets: Vec<Target> = entries
            .iter()
            .map(|row| (row.2.map(|id| id.0), row.3.map(|id| id.0)))
            .collect();
        let titles = Titles::load(state, principal, &targets).await?;
        entries.retain(|row| {
            row.1.to_lowercase().contains(&search)
                || titles
                    .item((row.2.map(|id| id.0), row.3.map(|id| id.0)))
                    .is_some_and(|item| item.title.to_lowercase().contains(&search))
        });
    }
    // The id settles imports of the same second, so pages never overlap.
    entries.sort_by_key(|row| std::cmp::Reverse((row.5.as_ref().map(|at| at.get()), row.0.0)));
    let has_more = entries.len() > query.offset.saturating_add(PAGE_SIZE);
    let ids: Vec<DbUuid> = entries
        .iter()
        .skip(query.offset)
        .take(PAGE_SIZE)
        .map(|row| row.0)
        .collect();
    let mut entries = downloads.recorded_views(&ids).await?;
    attach_titles(state, principal, &mut entries).await?;
    Ok(HistoryPage {
        entries,
        has_more,
        clients: clients.into_iter().collect(),
    })
}

impl Downloads {
    /// The rows `ids`, in that order, as the history shows them.
    async fn recorded_views(&self, ids: &[DbUuid]) -> Result<Vec<DownloadView>, DownloadsError> {
        let mut rows: HashMap<Uuid, downloads::Model> = downloads::Entity::find()
            .filter(downloads::Column::Id.is_in(ids.iter().copied()))
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|row| (row.id.0, row))
            .collect();
        let configs = self.list_client_configs().await?;
        let cached: HashMap<String, CachedClientStatuses> = rows
            .values()
            .filter_map(|row| row.download_client.as_ref())
            .collect::<HashSet<_>>()
            .into_iter()
            .filter_map(|name| Some((name.clone(), self.cached_client_statuses(name)?)))
            .collect();
        let mut views: Vec<DownloadView> = ids
            .iter()
            .filter_map(|id| rows.remove(&id.0))
            .map(|row| recorded_view(&row, &configs, &cached))
            .collect();
        self.enrich_rematch_eligibility(&mut views).await;
        Ok(views)
    }

    /// Takes `row` off the queue once its torrent is gone: an import stays as
    /// its record, anything else is deleted.
    pub(crate) async fn retire_download(
        &self,
        row: &downloads::Model,
    ) -> Result<(), DownloadsError> {
        if row.imported_at.is_none() {
            self.delete_download(row.id.0).await?;
            return Ok(());
        }
        let Some(current) = self.get_download(row.id.0).await? else {
            return Ok(());
        };
        let now = UtcSeconds::new(self.now());
        self.update_download(current.clone(), |active| {
            keep_record(&current, active, now);
        })
        .await?;
        Ok(())
    }

    /// Dismisses what is wrong with an import, which keeps its record. Files
    /// left to match by hand take the torrent along: Remove After Import would
    /// otherwise delete them.
    pub(crate) async fn settle_import(&self, row: downloads::Model) -> Result<(), DownloadsError> {
        if unresolved(&row) {
            return self.retire_download(&row).await;
        }
        self.update_download(row, |active| {
            clear_import_failure(active);
            clear_removal(active);
        })
        .await?;
        Ok(())
    }

    /// Whether the torrent of an imported row left its client, so that another
    /// download may take it. One that somebody added again has not.
    pub(crate) fn left_client(&self, row: &downloads::Model) -> bool {
        row.imported_at.is_some()
            && row.client_removed_at.is_some()
            && row.removal_requested_at.is_none()
            && row
                .download_client
                .as_deref()
                .and_then(|name| self.cached_client_statuses(name))
                .is_none_or(|cached| cached_torrent(row, &cached).is_none())
    }

    /// Notes which imported torrents left their client since the last poll, and
    /// which came back. Only a client that answered counts. One with Remove
    /// After Import is left to [`Downloads::finish_pending_client_removal`]:
    /// a torrent added again there must not look like one still to remove.
    pub(crate) async fn note_departures(
        &self,
        views: &[DownloadView],
        configs: &[ClientConfig],
    ) -> Result<(), DownloadsError> {
        let removes: HashSet<&str> = configs
            .iter()
            .filter(|config| config.remove_completed)
            .map(|config| config.name.as_str())
            .collect();
        let noted: HashSet<Uuid> = downloads::Entity::find()
            .select_only()
            .column(downloads::Column::Id)
            .filter(downloads::Column::ImportedAt.is_not_null())
            .filter(downloads::Column::ClientRemovedAt.is_not_null())
            .into_tuple::<DbUuid>()
            .all(self.db.conn())
            .await?
            .into_iter()
            .map(|id| id.0)
            .collect();
        let changed = |in_client: bool| -> Vec<DbUuid> {
            views
                .iter()
                .filter(|view| {
                    view.imported_at.is_some()
                        && view.in_client == Some(in_client)
                        && noted.contains(&view.id) == in_client
                        && !view
                            .download_client
                            .as_deref()
                            .is_some_and(|name| removes.contains(name))
                })
                .map(|view| DbUuid(view.id))
                .collect()
        };
        let now = Some(UtcSeconds::new(self.now()));
        self.set_client_removed_at(&changed(false), now).await?;
        self.set_client_removed_at(&changed(true), None).await
    }

    async fn set_client_removed_at(
        &self,
        ids: &[DbUuid],
        at: Option<UtcSeconds>,
    ) -> Result<(), DownloadsError> {
        for chunk in ids.chunks(ID_CHUNK) {
            downloads::Entity::update_many()
                .set(downloads::ActiveModel {
                    client_removed_at: Set(at),
                    ..<downloads::ActiveModel as sea_orm::ActiveModelTrait>::default()
                })
                .filter(downloads::Column::Id.is_in(chunk.iter().copied()))
                .filter(downloads::Column::ImportedAt.is_not_null())
                .exec(self.db.conn())
                .await?;
        }
        Ok(())
    }
}
