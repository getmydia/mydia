use std::sync::Arc;

use utoipa::openapi::path::Paths;
use utoipa::openapi::{Info, OpenApi};

use crate::Feature;

/// Kernel paths merged with every feature's, features prefixed with
/// `/api/v1/{name}` so the document matches the served routes.
pub fn merged_openapi(features: &[Arc<dyn Feature>]) -> OpenApi {
    let mut doc = OpenApi::new(Info::new("mydia", env!("CARGO_PKG_VERSION")), Paths::new());
    for feature in features {
        let prefix = format!("/api/v1/{}", feature.name());
        let mut sub = feature.openapi();
        let paths = std::mem::take(&mut sub.paths.paths);
        for (path, item) in paths {
            doc.paths.paths.insert(format!("{prefix}{path}"), item);
        }
        sub.paths = Paths::new();
        doc.merge(sub);
    }
    doc
}
