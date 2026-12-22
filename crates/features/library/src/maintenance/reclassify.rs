//! `Mydia.Media.CategoryClassifier` and `Mydia.Jobs.MediaReclassify`.

use mydia_core::auth::Role;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_events::activity::{ActivityRecord, Severity};
use mydia_events::{Audience, Event, EventBus};
use mydia_jobs::{Job, Outcome, Worker, WorkerDef};
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, IntoActiveModel as _,
    QueryFilter as _, QuerySelect as _, Set,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::duplicates::by_chunks;
use crate::edits::ItemUpdated;
use crate::entities::{media_files, media_items};
use crate::{Library, LibraryError};

/// `use Oban.Worker, queue: :media, max_attempts: 1`.
pub const MEDIA_RECLASSIFY: WorkerDef = WorkerDef::new("Mydia.Jobs.MediaReclassify")
    .queue("media")
    .max_attempts(1);

#[derive(Debug, Clone, Serialize)]
pub struct MediaReclassifyStarted {
    pub library_path_id: String,
}

impl Event for MediaReclassifyStarted {
    const TOPIC: &'static str = "library.reclassify_started";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MediaReclassifyCompleted {
    pub library_path_id: String,
    pub total: usize,
    pub updated: usize,
    pub skipped: usize,
    pub unchanged: usize,
    /// Why the run failed, so a page waiting for it can stop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Event for MediaReclassifyCompleted {
    const TOPIC: &'static str = "library.reclassify_completed";

    fn audience(&self) -> Audience {
        Audience::MinRole(Role::Admin)
    }
}

/// Summary of a reclassification pass (`Media.reclassify_media_items/2`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[schema(as = LibraryReclassifySummary)]
pub struct ReclassifySummary {
    pub total: usize,
    pub updated: usize,
    pub skipped: usize,
    pub unchanged: usize,
}

/// Classifies a media item into one of Mydia's six categories using TMDB and
/// TVDB metadata signals (`Mydia.Media.CategoryClassifier.classify/1`).
#[must_use]
pub fn classify(media_type: &str, metadata_json: Option<&str>) -> &'static str {
    let parsed: Option<Value> = metadata_json.and_then(|s| serde_json::from_str(s).ok());
    let genres = parsed.as_ref().map(extract_genres).unwrap_or_default();
    let origin_countries = parsed
        .as_ref()
        .map(extract_origin_countries)
        .unwrap_or_default();
    let orig_lang = parsed
        .as_ref()
        .and_then(|v| v.get("original_language").and_then(Value::as_str))
        .unwrap_or("");

    let animated = genres.iter().any(|g| g == "Animation" || g == "Anime");
    let japanese_origin = origin_countries
        .iter()
        .any(|c| c.eq_ignore_ascii_case("JP") || c.eq_ignore_ascii_case("JPN"))
        || orig_lang.eq_ignore_ascii_case("ja")
        || orig_lang.eq_ignore_ascii_case("jpn")
        || genres.iter().any(|g| g == "Anime");

    match media_type {
        "movie" => {
            if animated && japanese_origin {
                "anime_movie"
            } else if animated {
                "cartoon_movie"
            } else {
                "movie"
            }
        }
        "tv_show" => {
            if animated && japanese_origin {
                "anime_series"
            } else if animated {
                "cartoon_series"
            } else {
                "tv_show"
            }
        }
        _ => "movie",
    }
}

fn extract_genres(v: &Value) -> Vec<String> {
    let Some(arr) = v.get("genres").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|el| {
            el.as_str()
                .map(str::to_owned)
                .or_else(|| el.get("name").and_then(Value::as_str).map(str::to_owned))
        })
        .collect()
}

fn extract_origin_countries(v: &Value) -> Vec<String> {
    let Some(arr) = v.get("origin_country").and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|el| el.as_str().map(str::to_owned))
        .collect()
}

/// Reclassifies the given media item ids (`Media.reclassify_media_items/2`).
pub async fn reclassify_media_items(
    lib: &Library,
    ids: &[Uuid],
    force: bool,
) -> Result<ReclassifySummary, LibraryError> {
    if ids.is_empty() {
        return Ok(ReclassifySummary::default());
    }
    let conn = lib.db.conn();
    let items = by_chunks(ids, |chunk| {
        media_items::Entity::find()
            .filter(media_items::Column::Id.is_in(chunk))
            .all(conn)
    })
    .await?;

    let mut summary = ReclassifySummary {
        total: items.len(),
        ..Default::default()
    };
    let now = lib.clock.now();

    for item in items {
        if item.category_override && !force {
            summary.skipped += 1;
            continue;
        }
        let new_cat = classify(&item.r#type, item.metadata.as_deref());
        let old_cat = item.category.clone();
        if old_cat.as_deref() == Some(new_cat) {
            summary.unchanged += 1;
            continue;
        }
        let item_id = item.id.0;
        let title = item.title.clone();
        let media_type = item.r#type.clone();
        let mut active = item.into_active_model();
        active.category = Set(Some(new_cat.to_owned()));
        active.updated_at = Set(UtcSeconds::new(now));
        match active.update(lib.db.conn()).await {
            Ok(_) => {
                summary.updated += 1;
                lib.events.publish(ItemUpdated { id: item_id });
                lib.events.publish(ActivityRecord {
                    category: "media".into(),
                    kind: "media_item.updated".into(),
                    actor_type: Some("system".into()),
                    actor_id: Some("media_context".into()),
                    resource_type: Some("media_item".into()),
                    resource_id: Some(item_id),
                    severity: Severity::Info,
                    metadata: json!({
                        "title": title,
                        "media_type": media_type,
                        "reason": "Updated",
                        "changes": {
                            "category": {
                                "old": old_cat,
                                "new": new_cat,
                            }
                        }
                    }),
                });
            }
            Err(_) => summary.skipped += 1,
        }
    }

    Ok(summary)
}

/// Lists distinct media item ids with untrashed direct files in `lp_id`
/// (`MediaFiles.list_media_ids_in_library_path/1`).
pub async fn list_media_ids_in_library_path(
    lib: &Library,
    lp_id: Uuid,
) -> Result<Vec<Uuid>, LibraryError> {
    let raw: Vec<Option<DbUuid>> = media_files::Entity::find()
        .select_only()
        .column(media_files::Column::MediaItemId)
        .filter(media_files::Column::LibraryPathId.eq(DbUuid(lp_id)))
        .filter(media_files::Column::MediaItemId.is_not_null())
        .filter(media_files::Column::TrashedAt.is_null())
        .distinct()
        .into_tuple()
        .all(lib.db.conn())
        .await?;
    Ok(raw.into_iter().flatten().map(|id| id.0).collect())
}

#[derive(Debug, Deserialize)]
struct MediaReclassifyArgs {
    library_path_id: String,
}

/// `Mydia.Jobs.MediaReclassify` worker.
pub struct MediaReclassifyWorker {
    lib: Library,
    events: EventBus,
}

impl MediaReclassifyWorker {
    pub fn new(lib: Library, events: EventBus) -> Self {
        Self { lib, events }
    }
}

#[mydia_jobs::async_trait]
impl Worker for MediaReclassifyWorker {
    fn def(&self) -> &WorkerDef {
        &MEDIA_RECLASSIFY
    }

    async fn perform(&self, job: &Job) -> Outcome {
        let args: MediaReclassifyArgs = match serde_json::from_value(job.args.clone()) {
            Ok(a) => a,
            Err(e) => return Outcome::Discard(format!("invalid MediaReclassify args: {e}")),
        };
        let Ok(lp_uuid) = Uuid::parse_str(&args.library_path_id) else {
            return Outcome::Discard("invalid library_path_id".to_owned());
        };
        self.events.publish(MediaReclassifyStarted {
            library_path_id: args.library_path_id.clone(),
        });
        let (summary, error) = match self.execute(&args.library_path_id, lp_uuid).await {
            Ok(summary) => (summary, None),
            Err(reason) => (ReclassifySummary::default(), Some(reason)),
        };
        self.events.publish(MediaReclassifyCompleted {
            library_path_id: args.library_path_id,
            total: summary.total,
            updated: summary.updated,
            skipped: summary.skipped,
            unchanged: summary.unchanged,
            error: error.clone(),
        });
        error.map_or(Outcome::Ok, Outcome::Error)
    }
}

impl MediaReclassifyWorker {
    async fn execute(&self, id: &str, lp_id: Uuid) -> Result<ReclassifySummary, String> {
        let lp = match &self.lib.paths {
            Some(dir) => dir.get(id).await.ok().flatten(),
            None => None,
        };
        if lp.is_none() {
            return Err("library_path_not_found".to_owned());
        }
        let media_ids = list_media_ids_in_library_path(&self.lib, lp_id)
            .await
            .map_err(|e| e.to_string())?;
        reclassify_media_items(&self.lib, &media_ids, false)
            .await
            .map_err(|e| e.to_string())
    }
}
