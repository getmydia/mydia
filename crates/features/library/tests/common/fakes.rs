//! Test fakes for the download importer hook and library path directory.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use mydia_library::hooks::{
    DownloadImportComplete, DownloadImportFailure, DownloadImporter, DownloadRecord,
    DownloadSourceFile, LibraryPathData, LibraryPathDirectory, MediaServerNotifier,
};
use sea_orm::{ConnectionTrait as _, DatabaseTransaction, Statement};
use serde_json::Value;
use uuid::Uuid;

#[expect(
    clippy::struct_excessive_bools,
    reason = "test fake: independent flags for driving each importer hook branch"
)]
#[derive(Default)]
pub struct FakeState {
    pub record: Option<DownloadRecord>,
    pub files: Vec<DownloadSourceFile>,
    pub list_error: Option<String>,
    pub consumes: bool,
    pub consumes_error: Option<String>,
    pub removed_from_client: bool,
    /// Whether the row was already marked imported when the torrent was removed.
    pub removed_after_import: bool,
    /// Recording a finished import fails, as on a locked database.
    pub fail_import_success: bool,
    pub successes: Vec<DownloadImportComplete>,
    pub failures: Vec<(Uuid, DownloadImportFailure)>,
    pub metadata_updates: Vec<(Uuid, Value)>,
    pub unresolved_updates: Vec<(Uuid, Value)>,
    pub rematch_metadata_updates: Vec<(Uuid, Value)>,
    pub rematch_failures: Vec<(Uuid, String)>,
    pub broadcasts: Vec<Uuid>,
    pub fail_rematch_metadata: bool,
    pub fail_unresolved_files: bool,
    /// Reading the row fails once its unresolved files are stored.
    pub fail_reread: bool,
    pub deleted_mid_rematch: bool,
}

#[derive(Clone, Default)]
pub struct FakeImporter {
    pub state: Arc<Mutex<FakeState>>,
}

impl FakeImporter {
    pub fn with_record(record: DownloadRecord) -> Self {
        let fake = Self::default();
        fake.state.lock().unwrap().record = Some(record);
        fake
    }

    pub fn set_files(&self, files: Vec<DownloadSourceFile>) {
        self.state.lock().unwrap().files = files;
    }

    pub fn set_list_error(&self, error: &str) {
        self.state.lock().unwrap().list_error = Some(error.to_owned());
    }

    pub fn set_consumes(&self, consumes: bool) {
        self.state.lock().unwrap().consumes = consumes;
    }
}

#[async_trait]
impl DownloadImporter for FakeImporter {
    async fn get_download(&self, download_id: Uuid) -> Result<Option<DownloadRecord>, String> {
        let state = self.state.lock().unwrap();
        if state.fail_reread && !state.unresolved_updates.is_empty() {
            return Err("busy".into());
        }
        Ok(state
            .record
            .as_ref()
            .filter(|record| record.id == download_id)
            .cloned())
    }

    async fn list_download_files(
        &self,
        _download: &DownloadRecord,
        _save_path: Option<&str>,
    ) -> Result<Vec<DownloadSourceFile>, String> {
        let state = self.state.lock().unwrap();
        if let Some(error) = &state.list_error {
            return Err(error.clone());
        }
        Ok(state.files.clone())
    }

    async fn consumes_source(&self, _download: &DownloadRecord) -> Result<bool, String> {
        let state = self.state.lock().unwrap();
        state.consumes_error.clone().map_or(Ok(state.consumes), Err)
    }

    async fn record_import_success(
        &self,
        download_id: Uuid,
        update: DownloadImportComplete,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if state.fail_import_success {
            return Err("database is locked".into());
        }
        state.successes.push(update.clone());
        if let Some(record) = state.record.as_mut()
            && record.id == download_id
        {
            record.imported_at = Some(update.imported_at);
            record.match_status = update.match_status;
            if let Some(metadata) = update.metadata {
                record.metadata = Some(metadata);
            }
        }
        Ok(())
    }

    async fn record_import_failure(
        &self,
        download_id: Uuid,
        failure: DownloadImportFailure,
    ) -> Result<(), String> {
        self.state
            .lock()
            .unwrap()
            .failures
            .push((download_id, failure));
        Ok(())
    }

    async fn update_download_metadata(
        &self,
        download_id: Uuid,
        metadata: Value,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.metadata_updates.push((download_id, metadata.clone()));
        if let Some(record) = state.record.as_mut()
            && record.id == download_id
        {
            record.metadata = Some(metadata);
        }
        Ok(())
    }

    async fn set_unresolved_files(&self, download_id: Uuid, metadata: Value) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if state.fail_unresolved_files {
            return Err("busy".into());
        }
        state
            .unresolved_updates
            .push((download_id, metadata.clone()));
        if let Some(record) = state.record.as_mut()
            && record.id == download_id
        {
            record.match_status = Some("unresolved_files".to_owned());
            record.metadata = Some(metadata);
        }
        Ok(())
    }

    async fn map_path(&self, _download: &DownloadRecord, path: &str) -> Result<String, String> {
        Ok(path.to_owned())
    }

    async fn remove_from_client(&self, _download: &DownloadRecord) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.removed_from_client = true;
        state.removed_after_import = state
            .record
            .as_ref()
            .is_some_and(|record| record.imported_at.is_some());
        Ok(())
    }

    async fn update_rematch_metadata(
        &self,
        download_id: Uuid,
        metadata: Value,
    ) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        if state.fail_rematch_metadata {
            return Err("provenance failed".into());
        }
        state.rematch_metadata_updates.push((download_id, metadata));
        if state.deleted_mid_rematch {
            state.record = None;
            return Ok(());
        }
        let last = state
            .rematch_metadata_updates
            .last()
            .map(|(_, metadata)| metadata.clone());
        if let Some(record) = state.record.as_mut()
            && record.id == download_id
        {
            record.metadata = last;
        }
        Ok(())
    }

    async fn update_rematch_metadata_in(
        &self,
        txn: &DatabaseTransaction,
        download_id: Uuid,
        metadata: Value,
    ) -> Result<(), String> {
        {
            let mut state = self.state.lock().unwrap();
            if state.fail_rematch_metadata {
                return Err("provenance failed".into());
            }
            state
                .rematch_metadata_updates
                .push((download_id, metadata.clone()));
            if state.deleted_mid_rematch {
                state.record = None;
                return Ok(());
            }
        }
        let sql = format!(
            "UPDATE downloads SET metadata = '{}' WHERE id = '{}'",
            metadata.to_string().replace('\'', "''"),
            download_id
        );
        txn.execute_raw(Statement::from_string(txn.get_database_backend(), sql))
            .await
            .map_err(|error| error.to_string())?;
        let mut state = self.state.lock().unwrap();
        if let Some(record) = state.record.as_mut()
            && record.id == download_id
        {
            record.metadata = Some(metadata);
        }
        Ok(())
    }

    async fn record_rematch_failure(&self, download_id: Uuid, error: &str) -> Result<(), String> {
        self.state
            .lock()
            .unwrap()
            .rematch_failures
            .push((download_id, error.to_owned()));
        Ok(())
    }

    async fn broadcast_download_update(&self, download_id: Uuid) -> Result<(), String> {
        self.state.lock().unwrap().broadcasts.push(download_id);
        Ok(())
    }
}

#[derive(Clone)]
pub struct TestPaths {
    pub paths: Vec<LibraryPathData>,
    pub categories: HashMap<String, std::collections::BTreeMap<String, String>>,
    pub disabled: Vec<String>,
    pub default_movies: Option<String>,
    pub default_series: Option<String>,
}

impl TestPaths {
    pub fn new(paths: Vec<LibraryPathData>) -> Self {
        Self {
            paths,
            categories: HashMap::new(),
            disabled: Vec::new(),
            default_movies: None,
            default_series: None,
        }
    }

    pub fn lp(id: Uuid, path: &str, kind: &str) -> LibraryPathData {
        LibraryPathData {
            id: id.to_string(),
            path: path.to_owned(),
            r#type: kind.to_owned(),
            monitored: true,
            scan_interval: None,
            last_scan_at: None,
            auto_organize: false,
            auto_import: false,
            write_nfo: false,
            auto_rename: false,
            tv_metadata_source: None,
        }
    }
}

#[async_trait]
impl LibraryPathDirectory for TestPaths {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        Ok(self
            .paths
            .iter()
            .filter(|p| !self.disabled.contains(&p.id))
            .cloned()
            .collect())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self.paths.iter().find(|p| p.id == id).cloned())
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(ids
            .iter()
            .filter_map(|id| {
                let s = id.to_string();
                self.paths
                    .iter()
                    .find(|p| p.id == s)
                    .map(|p| (*id, p.path.clone()))
            })
            .collect())
    }

    async fn disabled(&self, id: &str) -> Result<bool, String> {
        Ok(self.disabled.iter().any(|d| d == id))
    }

    async fn default_path(&self, kind: &str) -> Result<Option<LibraryPathData>, String> {
        let wanted = match kind {
            "movies" => self.default_movies.as_deref(),
            "series" => self.default_series.as_deref(),
            _ => None,
        };
        Ok(wanted.and_then(|id| self.paths.iter().find(|p| p.id == id).cloned()))
    }

    async fn category_paths(
        &self,
        id: &str,
    ) -> Result<std::collections::BTreeMap<String, String>, String> {
        Ok(self.categories.get(id).cloned().unwrap_or_default())
    }
}

/// A `MediaServerNotifier` that records each `notify_all(path)` call.
#[derive(Clone, Default)]
pub struct RecordingNotifier(pub Arc<Mutex<Vec<Option<String>>>>);

impl RecordingNotifier {
    pub fn calls(&self) -> Vec<Option<String>> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl MediaServerNotifier for RecordingNotifier {
    async fn notify_all(&self, path: Option<&str>) -> Result<(), String> {
        self.0.lock().unwrap().push(path.map(str::to_owned));
        Ok(())
    }
}
