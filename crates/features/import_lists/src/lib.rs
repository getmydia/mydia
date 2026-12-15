//! The `import_lists` feature slice. See `AGENTS.md` for what it owns.

pub mod entities;

use mydia_http::Feature;

/// The `import_lists` slice, mounted at `/api/v1/import-lists`. No routes yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct ImportListsFeature;

impl Feature for ImportListsFeature {
    fn name(&self) -> &'static str {
        "import-lists"
    }
}
