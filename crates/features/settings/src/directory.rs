//! `library`'s `LibraryPathDirectory` hook over [`LibraryPaths`]: the
//! player API's libraries and the roots its file paths are under.

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use mydia_library::hooks::{LibraryPathData, LibraryPathDirectory, ScanRecord};
use uuid::Uuid;

use crate::{LibraryPathView, LibraryPaths};

pub(crate) struct Directory(pub(crate) LibraryPaths);

fn data(v: LibraryPathView) -> LibraryPathData {
    LibraryPathData {
        id: v.id,
        path: v.path,
        r#type: v.r#type,
        monitored: v.monitored,
        scan_interval: v.scan_interval,
        last_scan_at: v.last_scan_at,
        auto_organize: v.auto_organize,
        auto_import: v.auto_import,
        write_nfo: v.write_nfo,
        auto_rename: v.auto_rename,
        tv_metadata_source: Some(v.tv_metadata_source),
    }
}

#[async_trait]
impl LibraryPathDirectory for Directory {
    async fn list(&self) -> Result<Vec<LibraryPathData>, String> {
        let paths = self.0.list().await.map_err(|e| e.to_string())?;
        Ok(paths.into_iter().map(data).collect())
    }

    async fn get(&self, id: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self.0.get(id).await.map_err(|e| e.to_string())?.map(data))
    }

    async fn roots(&self, ids: &[Uuid]) -> Result<HashMap<Uuid, String>, String> {
        Ok(self
            .0
            .roots(ids)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect())
    }

    async fn roots_in(
        &self,
        txn: &sea_orm::DatabaseTransaction,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, String>, String> {
        Ok(self
            .0
            .roots_in(txn, ids)
            .await
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect())
    }

    async fn all_roots(&self) -> Result<Vec<(Uuid, String)>, String> {
        self.0.all_roots().await.map_err(|e| e.to_string())
    }

    async fn record_scan(&self, id: Uuid, record: ScanRecord) -> Result<(), String> {
        self.0
            .record_scan(id, record.status, record.error, record.at)
            .await
            .map_err(|e| e.to_string())
    }

    async fn disabled(&self, id: &str) -> Result<bool, String> {
        self.0.is_disabled(id).await.map_err(|e| e.to_string())
    }

    async fn default_path(&self, kind: &str) -> Result<Option<LibraryPathData>, String> {
        Ok(self
            .0
            .default_for(kind)
            .await
            .map_err(|e| e.to_string())?
            .map(data))
    }

    async fn category_paths(&self, id: &str) -> Result<BTreeMap<String, String>, String> {
        self.0.category_paths(id).await.map_err(|e| e.to_string())
    }

    async fn display_name(&self, id: &str) -> Result<Option<String>, String> {
        self.0.display_name(id).await.map_err(|e| e.to_string())
    }
}
