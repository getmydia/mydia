use std::sync::Arc;

use utoipa::OpenApi;
use utoipa::openapi::Info;
use utoipa::openapi::path::Paths;

use crate::Feature;
use crate::router::{__path_health, __path_openapi_doc, Health};
use crate::sse::__path_events;

#[derive(OpenApi)]
#[openapi(paths(health, openapi_doc, events), components(schemas(Health)))]
struct KernelDoc;

/// Kernel paths merged with every feature's, features prefixed with
/// `/api/v1/{name}` so the document matches the served routes. Legacy
/// documents already use absolute paths and are merged as they are.
pub fn merged_openapi(features: &[Arc<dyn Feature>]) -> utoipa::openapi::OpenApi {
    let mut doc = KernelDoc::openapi();
    doc.info = Info::new("mydia", crate::router::build_version());
    for feature in features {
        let prefix = format!("/api/v1/{}", feature.name());
        let mut sub = feature.openapi();
        let paths = std::mem::take(&mut sub.paths.paths);
        for (path, item) in paths {
            doc.paths.paths.insert(format!("{prefix}{path}"), item);
        }
        sub.paths = Paths::new();
        doc.merge(sub);
        doc.merge(feature.legacy_openapi());
    }
    doc
}
