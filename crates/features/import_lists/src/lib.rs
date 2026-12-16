//! The `import_lists` feature slice. See `AGENTS.md` for what it owns.

pub mod domain;
pub mod entities;
mod error;
pub mod provider;
pub mod service;
pub mod settings;

pub use error::ImportListsError;
pub use service::{
    AddPendingStats, CreateFromPresetInput, CreateImportListInput, ImportListAddContext,
    ImportListAddHook, ImportListAddOutcome, ImportListItemCounts, ImportListItemView,
    ImportListSyncCompleted, ImportListView, ImportListsService, PresetView, SyncStats,
    TestConnectionInput, TestConnectionResult, UpdateImportListInput, UpsertOutcome,
};

use mydia_http::Feature;

/// The `import_lists` slice, mounted at `/api/v1/import-lists`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct ImportListsFeature;

impl Feature for ImportListsFeature {
    fn name(&self) -> &'static str {
        "import-lists"
    }
}
