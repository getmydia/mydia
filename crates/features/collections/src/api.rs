//! REST under `/api/v1/collections` for the SPA's `/collections`,
//! `/collections/:id`, `/sections/:id` and `/sections/new` pages (Elixir
//! `CollectionLive`, `SectionLive.New` and the section mode of
//! `MediaLive.Index`). Thin: everything goes through [`Collections`]. Any
//! signed-in user manages their own collections; only admins may share. A
//! malformed or invisible id is 404.
#![allow(
    unused_qualifications,
    reason = "the `utoipa::path` expansion qualifies the `params` type"
)]

use std::collections::BTreeMap;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use mydia_core::auth::Principal;
use mydia_http::auth::CurrentUser;
use mydia_http::{ApiError, AppState};
use mydia_library::listing::{ListingPage, ListingQuery, MediaKind, Quality, SortKey, Status};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, OpenApi, ToSchema};
use uuid::Uuid;

use crate::fields::{self, FieldDef, InputOpts, ValueOption};
use crate::manage::{CollectionAttrs, ListFilter, SIDEBAR_ICONS};
use crate::presets::{self, Preset, SectionPreset};
use crate::rules::{self, VALID_SORT_FIELDS};
use crate::rules_form::{FormCondition, FormValue, RulesForm};
use crate::service::{CollectionView, Collections, CollectionsError};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(list).post(create))
        .route("/presets", get(list_presets))
        .route("/presets/{key}", post(add_preset))
        .route("/rules/fields", get(rule_fields))
        .route("/rules/preview", post(preview))
        .route("/sections", get(list_sections).post(add_section))
        .route("/sections/presets", get(section_presets))
        .route("/sections/{id}", get(section).patch(update_section))
        .route("/sections/{id}/items", get(section_items))
        .route("/for-item/{media_item_id}", get(for_item))
        .route("/favorites/{media_item_id}/toggle", post(toggle_favorite))
        .route("/{id}", get(show).patch(update).delete(destroy))
        .route("/{id}/items", get(items).post(add_items))
        .route("/{id}/items/order", put(reorder))
        .route("/{id}/items/remove", post(remove_items))
        .route("/{id}/playable", get(playable))
        .route(
            "/{id}/items/{media_item_id}",
            axum::routing::delete(remove_item),
        )
        .route("/{id}/pin", post(pin).delete(unpin))
        .merge(crate::smart_space_api::routes())
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list,
        create,
        show,
        update,
        destroy,
        items,
        playable,
        add_items,
        remove_item,
        remove_items,
        reorder,
        pin,
        unpin,
        list_presets,
        add_preset,
        rule_fields,
        preview,
        list_sections,
        add_section,
        section_presets,
        section,
        update_section,
        section_items,
        for_item,
        toggle_favorite
    ),
    components(schemas(
        CollectionBody,
        CreateBody,
        UpdateBody,
        RulesForm,
        FormCondition,
        FormValue,
        ItemCard,
        ItemsPage,
        PlayableItem,
        PlayableQueue,
        IdsBody,
        Added,
        Removed,
        PinBody,
        PresetCard,
        PresetCatalog,
        Preset,
        SectionPreset,
        RuleFields,
        FieldDef,
        InputOpts,
        ValueOption,
        OperatorLabel,
        Preview,
        SectionBody,
        SectionPage,
        SectionPatch,
        SectionCreate
    )),
    tags((name = "collections", description = "Collections, smart collections and sidebar sections"))
)]
pub(crate) struct Doc;

fn service(state: &AppState) -> Collections {
    Collections::from_state(state)
}

fn parse_id(id: &str) -> Result<Uuid, CollectionsError> {
    Uuid::parse_str(id).map_err(|_| CollectionsError::NotFound)
}

/// A collection as the pages show it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent flags of a JSON body"
)]
pub struct CollectionBody {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    /// `manual` or `smart`.
    #[serde(rename = "type")]
    pub kind: String,
    /// `private` or `shared`.
    pub visibility: String,
    pub is_system: bool,
    /// Whether the caller owns it (and so may edit it).
    pub owned: bool,
    pub sort_order: String,
    /// The stored smart rules (null for manual collections or rules that
    /// are not JSON).
    #[schema(value_type = Option<Object>)]
    pub rules: Option<Value>,
    pub pinned: bool,
    pub sidebar_icon: Option<String>,
    pub exclusive: bool,
    /// Whether it may be made exclusive (`exclusive_eligible?/1`).
    pub exclusive_eligible: bool,
    /// Items the caller may see.
    pub item_count: u64,
    /// Raw poster paths of the first (up to four) items that have one.
    pub poster_paths: Vec<String>,
}

impl CollectionBody {
    fn new(svc: &Collections, caller: Uuid, v: CollectionView) -> CollectionBody {
        let exclusive_eligible = svc.exclusive_eligible(&v);
        CollectionBody {
            id: v.id,
            rules: v
                .smart_rules
                .as_deref()
                .and_then(|t| serde_json::from_str(t).ok()),
            owned: v.owner == caller,
            pinned: v.pinned_position.is_some(),
            name: v.name,
            description: v.description,
            kind: v.kind,
            visibility: v.visibility,
            is_system: v.is_system,
            sort_order: v.sort_order,
            sidebar_icon: v.sidebar_icon,
            exclusive: v.exclusive,
            exclusive_eligible,
            item_count: v.item_count,
            poster_paths: v.poster_paths,
        }
    }
}

/// `GET /` filters.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct ListParams {
    /// `manual` or `smart`.
    #[serde(rename = "type")]
    kind: Option<String>,
    /// `private` or `shared`.
    visibility: Option<String>,
    /// Name search.
    q: Option<String>,
}

/// The caller's own and every shared collection (system ones included), by
/// position then name.
#[utoipa::path(get, path = "", operation_id = "collections_list_collections", tag = "collections",
    params(ListParams),
    responses((status = 200, body = Vec<CollectionBody>), (status = 401, description = "Not signed in")))]
pub(crate) async fn list(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Query(params): Query<ListParams>,
) -> Result<Json<Vec<CollectionBody>>, ApiError> {
    let svc = service(&state);
    let filter = ListFilter {
        kind: params.kind,
        visibility: params.visibility,
        search: params.q,
    };
    let views = svc.list_filtered(&p, &filter).await?;
    Ok(Json(
        views
            .into_iter()
            .map(|v| CollectionBody::new(&svc, p.user_id, v))
            .collect(),
    ))
}

/// A new collection.
#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateBody {
    pub name: Option<String>,
    pub description: Option<String>,
    /// `manual` (default) or `smart`.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// `private` (default) or `shared` (admins only).
    pub visibility: Option<String>,
    /// The rules editor, for a smart collection.
    pub rules: Option<RulesForm>,
}

fn form_json(form: &RulesForm) -> Result<String, CollectionsError> {
    form.to_json()
        .map_err(|e| CollectionsError::InvalidRules(vec![e.to_string()]))
}

/// Creates a collection (`create_collection`). A smart collection's rules
/// come from the editor's form; changeset errors are 422 with the message
/// Elixir flashes, sharing as a non-admin 403.
#[utoipa::path(post, path = "", operation_id = "collections_create_collection", tag = "collections",
    request_body = CreateBody,
    responses((status = 201, body = CollectionBody), (status = 403, description = "Only admins may share"),
        (status = 422, description = "Invalid")))]
pub(crate) async fn create(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Json(body): Json<CreateBody>,
) -> Result<(StatusCode, Json<CollectionBody>), ApiError> {
    let svc = service(&state);
    let kind = body.kind.unwrap_or_else(|| "manual".to_owned());
    let smart_rules = if kind == "smart" {
        Some(form_json(&body.rules.unwrap_or_default())?)
    } else {
        None
    };
    let view = svc
        .create(
            &p,
            CollectionAttrs {
                name: Some(body.name.unwrap_or_default()),
                description: Some(body.description),
                kind: Some(kind),
                visibility: Some(body.visibility.unwrap_or_else(|| "private".to_owned())),
                smart_rules: Some(smart_rules),
                ..CollectionAttrs::default()
            },
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(CollectionBody::new(&svc, p.user_id, view)),
    ))
}

/// One collection the caller owns or that is shared.
#[utoipa::path(get, path = "/{id}", operation_id = "collections_get_collection", tag = "collections",
    params(("id" = String, Path)),
    responses((status = 200, body = CollectionBody), (status = 404, description = "Not found")))]
pub(crate) async fn show(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<CollectionBody>, ApiError> {
    let svc = service(&state);
    let view = svc
        .get(&p, parse_id(&id)?)
        .await?
        .ok_or(CollectionsError::NotFound)?;
    Ok(Json(CollectionBody::new(&svc, p.user_id, view)))
}

/// The edit form.
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateBody {
    pub name: Option<String>,
    pub description: Option<String>,
    pub visibility: Option<String>,
    /// New rules, for a smart collection (ignored for a manual one).
    pub rules: Option<RulesForm>,
}

/// Edits a collection the caller owns (`update_collection`): rules that
/// fail `SmartRules.validate/1` are 422 before anything is saved.
#[utoipa::path(patch, path = "/{id}", operation_id = "collections_update_collection", tag = "collections",
    params(("id" = String, Path)), request_body = UpdateBody,
    responses((status = 200, body = CollectionBody), (status = 403, description = "Not the owner, or a system collection"),
        (status = 404, description = "Not found"), (status = 422, description = "Invalid")))]
pub(crate) async fn update(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<UpdateBody>,
) -> Result<Json<CollectionBody>, ApiError> {
    let svc = service(&state);
    let id = parse_id(&id)?;
    let current = svc.get(&p, id).await?.ok_or(CollectionsError::NotFound)?;
    let smart_rules = match (&body.rules, current.is_smart()) {
        (Some(form), true) => {
            let json = form_json(form)?;
            rules::validate_text(&json).map_err(CollectionsError::InvalidRules)?;
            Some(Some(json))
        }
        _ => None,
    };
    let view = svc
        .update(
            &p,
            id,
            CollectionAttrs {
                name: body.name,
                description: Some(body.description),
                visibility: body.visibility,
                smart_rules,
                ..CollectionAttrs::default()
            },
        )
        .await?;
    Ok(Json(CollectionBody::new(&svc, p.user_id, view)))
}

/// Deletes a collection the caller owns (never a system one).
#[utoipa::path(delete, path = "/{id}", operation_id = "collections_delete_collection", tag = "collections",
    params(("id" = String, Path)),
    responses((status = 204), (status = 403, description = "Not the owner, or a system collection"),
        (status = 404, description = "Not found")))]
pub(crate) async fn destroy(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    service(&state).delete(&p, parse_id(&id)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A media item card.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ItemCard {
    pub id: Uuid,
    pub title: String,
    pub year: Option<i32>,
    /// `movie` or `tv_show`.
    #[serde(rename = "type")]
    pub kind: String,
    pub category: Option<String>,
    /// The effective poster path.
    pub poster_path: Option<String>,
}

pub(crate) async fn cards(
    state: &AppState,
    p: &Principal,
    ids: &[Uuid],
) -> Result<Vec<ItemCard>, ApiError> {
    let library = mydia_library::Library::from_state(state);
    let rows = library.visible_items(p, ids).await?;
    let ids: Vec<Uuid> = rows.iter().map(|r| r.id.0).collect();
    let mut posters = library.poster_paths(&ids).await?;
    Ok(rows
        .into_iter()
        .map(|r| ItemCard {
            id: r.id.0,
            poster_path: posters.remove(&r.id.0),
            title: r.title,
            year: r.year,
            kind: r.r#type,
            category: r.category,
        })
        .collect())
}

/// A page of a collection's items.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ItemsPage {
    pub items: Vec<ItemCard>,
    /// Every item the caller may see.
    pub total: u64,
}

/// `offset`/`limit`.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct PageParams {
    /// Items to skip (default 0).
    offset: Option<usize>,
    /// Items to return (default 50).
    limit: Option<usize>,
}

/// A page of the collection's items the caller may see: a manual one by
/// position, a smart one by its rules (sort and `limit`).
#[utoipa::path(get, path = "/{id}/items", operation_id = "collections_list_items", tag = "collections",
    params(("id" = String, Path), PageParams),
    responses((status = 200, body = ItemsPage), (status = 404, description = "Not found")))]
pub(crate) async fn items(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Query(page): Query<PageParams>,
) -> Result<Json<ItemsPage>, ApiError> {
    let svc = service(&state);
    let id = parse_id(&id)?;
    let view = svc.get(&p, id).await?.ok_or(CollectionsError::NotFound)?;
    let limit = page.limit.unwrap_or(50).clamp(1, 500);
    let offset = page.offset.unwrap_or(0);
    let ids = if view.is_smart() {
        // The rules' own limit caps the whole list; page within it.
        let all = svc
            .smart_ids(Some(&p), view.smart_rules.as_deref(), None, None)
            .await?;
        all.into_iter().skip(offset).take(limit).collect()
    } else {
        svc.items(&p, id, limit, offset).await?
    };
    Ok(Json(ItemsPage {
        items: cards(&state, &p, &ids).await?,
        total: view.item_count,
    }))
}

/// One entry of a Play All queue.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PlayableItem {
    /// `movie` or `episode`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The movie's or episode's id.
    pub id: Uuid,
    /// The best version file's id.
    pub file_id: Uuid,
    pub title: String,
}

/// What Play All queues.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct PlayableQueue {
    pub items: Vec<PlayableItem>,
}

/// How many of a collection's items Play All considers (`get_playable_items/3`'s default).
const PLAY_ALL_LIMIT: usize = 100;

/// The playable files of the collection's first 100 items for Play All
/// (`Collections.get_playable_items/3`): a movie with the file
/// `resolution_priority` ranks highest, a show's episodes with one by
/// season and episode. Empty when nothing has a file.
#[utoipa::path(get, path = "/{id}/playable", operation_id = "collections_list_playable", tag = "collections",
    params(("id" = String, Path)),
    responses((status = 200, body = PlayableQueue), (status = 404, description = "Not found")))]
pub(crate) async fn playable(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<PlayableQueue>, ApiError> {
    let svc = service(&state);
    let id = parse_id(&id)?;
    let items = svc
        .playable_items(&p, id, PLAY_ALL_LIMIT)
        .await?
        .into_iter()
        .map(|item| PlayableItem {
            kind: item.kind,
            id: item.id,
            file_id: item.file_id,
            title: item.title,
        })
        .collect();
    Ok(Json(PlayableQueue { items }))
}

/// Media item ids.
#[derive(Debug, Deserialize, ToSchema)]
pub struct IdsBody {
    pub media_item_ids: Vec<Uuid>,
}

/// How many items were added.
#[derive(Debug, Serialize, ToSchema)]
pub struct Added {
    pub added: u64,
}

/// Appends items to a manual collection the caller owns (`add_items`);
/// ones already there are skipped. An unknown id is 404 and adds nothing.
#[utoipa::path(post, path = "/{id}/items", operation_id = "collections_add_items", tag = "collections",
    params(("id" = String, Path)), request_body = IdsBody,
    responses((status = 200, body = Added), (status = 403, description = "Not the owner"),
        (status = 404, description = "Not found"), (status = 422, description = "A smart collection")))]
pub(crate) async fn add_items(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<IdsBody>,
) -> Result<Json<Added>, ApiError> {
    let added = service(&state)
        .add_items(&p, parse_id(&id)?, &body.media_item_ids)
        .await?;
    Ok(Json(Added { added }))
}

/// Removes an item from a manual collection the caller owns.
#[utoipa::path(delete, path = "/{id}/items/{media_item_id}", operation_id = "collections_remove_item", tag = "collections",
    params(("id" = String, Path), ("media_item_id" = String, Path)),
    responses((status = 204), (status = 403, description = "Not the owner"), (status = 404, description = "Not found")))]
pub(crate) async fn remove_item(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path((id, item)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let item = Uuid::parse_str(&item).map_err(|_| CollectionsError::ItemNotFound)?;
    service(&state)
        .remove_item(&p, parse_id(&id)?, item)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// How many items were removed.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = CollectionItemsRemoved)]
pub struct Removed {
    pub removed: u64,
}

/// Removes several items from a manual collection the caller owns; ones not
/// in it are ignored.
#[utoipa::path(post, path = "/{id}/items/remove", operation_id = "collections_remove_items", tag = "collections",
    params(("id" = String, Path)), request_body = IdsBody,
    responses((status = 200, body = Removed), (status = 403, description = "Not the owner"),
        (status = 404, description = "Not found"), (status = 422, description = "A smart collection")))]
pub(crate) async fn remove_items(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<IdsBody>,
) -> Result<Json<Removed>, ApiError> {
    let removed = service(&state)
        .remove_items(&p, parse_id(&id)?, &body.media_item_ids)
        .await?;
    Ok(Json(Removed { removed }))
}

/// Reorders a manual collection: each id's position becomes its index.
#[utoipa::path(put, path = "/{id}/items/order", operation_id = "collections_reorder_items", tag = "collections",
    params(("id" = String, Path)), request_body = IdsBody,
    responses((status = 204), (status = 403, description = "Not the owner"), (status = 404, description = "Not found")))]
pub(crate) async fn reorder(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<IdsBody>,
) -> Result<StatusCode, ApiError> {
    service(&state)
        .reorder(&p, parse_id(&id)?, &body.media_item_ids)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Pin options.
#[derive(Debug, Deserialize, ToSchema, Default)]
pub struct PinBody {
    /// Claim its items away from `/movies` and `/tv` (only if eligible).
    #[serde(default)]
    pub exclusive: bool,
    pub sidebar_icon: Option<String>,
}

/// Pins a smart collection the caller owns to their sidebar.
#[utoipa::path(post, path = "/{id}/pin", operation_id = "collections_pin_section", tag = "collections",
    params(("id" = String, Path)), request_body = PinBody,
    responses((status = 200, body = CollectionBody), (status = 403, description = "Not the owner"),
        (status = 404, description = "Not found"), (status = 422, description = "Not a smart collection")))]
pub(crate) async fn pin(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    body: Option<Json<PinBody>>,
) -> Result<Json<CollectionBody>, ApiError> {
    let svc = service(&state);
    let body = body.map(|b| b.0).unwrap_or_default();
    let view = svc
        .pin(
            &p,
            parse_id(&id)?,
            body.exclusive,
            body.sidebar_icon.map(Some),
        )
        .await?;
    Ok(Json(CollectionBody::new(&svc, p.user_id, view)))
}

/// Removes a collection from the caller's sidebar (it stays a collection).
#[utoipa::path(delete, path = "/{id}/pin", operation_id = "collections_unpin_section", tag = "collections",
    params(("id" = String, Path)),
    responses((status = 200, body = CollectionBody), (status = 403, description = "Not the owner"),
        (status = 404, description = "Not found")))]
pub(crate) async fn unpin(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<CollectionBody>, ApiError> {
    let svc = service(&state);
    let view = svc.unpin(&p, parse_id(&id)?).await?;
    Ok(Json(CollectionBody::new(&svc, p.user_id, view)))
}

/// A catalog preset with its match count.
#[derive(Debug, Serialize, ToSchema)]
pub struct PresetCard {
    #[serde(flatten)]
    pub preset: Preset,
    /// Items it would hold, over the whole library (Elixir counts
    /// unscoped).
    pub count: u64,
    /// Whether a collection the caller can see already has its name.
    pub added: bool,
}

/// The preset gallery.
#[derive(Debug, Serialize, ToSchema)]
pub struct PresetCatalog {
    pub groups: Vec<&'static str>,
    pub presets: Vec<PresetCard>,
}

/// The preset gallery, in Elixir's order and groups.
#[utoipa::path(get, path = "/presets", operation_id = "collections_list_presets", tag = "collections",
    responses((status = 200, body = PresetCatalog)))]
pub(crate) async fn list_presets(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
) -> Result<Json<PresetCatalog>, ApiError> {
    let svc = service(&state);
    let names = svc.names(&p).await?;
    let mut out = Vec::new();
    for preset in presets::list() {
        let text = preset.rules.to_string();
        let count = svc.smart_count(None, Some(&text)).await?;
        out.push(PresetCard {
            added: names.contains(&preset.name.to_lowercase()),
            preset,
            count,
        });
    }
    Ok(Json(PresetCatalog {
        groups: presets::GROUPS.to_vec(),
        presets: out,
    }))
}

/// Adds a catalog preset as a private smart collection (`add_preset`).
#[utoipa::path(post, path = "/presets/{key}", operation_id = "collections_add_preset", tag = "collections",
    params(("key" = String, Path)),
    responses((status = 201, body = CollectionBody), (status = 422, description = "Unknown preset")))]
pub(crate) async fn add_preset(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(key): Path<String>,
) -> Result<(StatusCode, Json<CollectionBody>), ApiError> {
    let svc = service(&state);
    let view = svc.add_preset(&p, &key).await?;
    Ok((
        StatusCode::CREATED,
        Json(CollectionBody::new(&svc, p.user_id, view)),
    ))
}

/// An operator and its label.
#[derive(Debug, Serialize, ToSchema)]
pub struct OperatorLabel {
    pub operator: &'static str,
    pub label: &'static str,
}

/// The rules editor's vocabulary.
#[derive(Debug, Serialize, ToSchema)]
pub struct RuleFields {
    pub fields: Vec<FieldDef>,
    pub operators: Vec<OperatorLabel>,
    /// Options per field with a value provider.
    pub values: BTreeMap<String, Vec<ValueOption>>,
    pub sort_fields: Vec<&'static str>,
    /// Icons a section may use.
    pub sidebar_icons: Vec<&'static str>,
}

/// Field definitions, operator labels and each field's value options
/// (`SmartRulesFields`).
#[utoipa::path(get, path = "/rules/fields", operation_id = "collections_get_rule_fields", tag = "collections",
    responses((status = 200, body = RuleFields)))]
pub(crate) async fn rule_fields(
    State(state): State<AppState>,
    CurrentUser(_p): CurrentUser,
) -> Result<Json<RuleFields>, ApiError> {
    let library = mydia_library::Library::from_state(&state);
    let genres = library.metadata_values("genres").await?;
    let languages = library.metadata_values("original_language").await?;
    let statuses = library.metadata_values("status").await?;
    Ok(Json(RuleFields {
        fields: fields::definitions(),
        operators: fields::OPERATOR_LABELS
            .iter()
            .map(|(operator, label)| OperatorLabel { operator, label })
            .collect(),
        values: fields::value_options(&genres, &languages, &statuses),
        sort_fields: VALID_SORT_FIELDS.to_vec(),
        sidebar_icons: SIDEBAR_ICONS.to_vec(),
    }))
}

/// What a rule set would hold.
#[derive(Debug, Serialize, ToSchema)]
pub struct Preview {
    /// The rules as they would be stored.
    #[schema(value_type = Object)]
    pub rules: Value,
    /// `SmartRules.validate/1`'s messages; empty when valid.
    pub errors: Vec<String>,
    pub count: u64,
    /// The first ten matches.
    pub items: Vec<ItemCard>,
}

/// Previews the editor's rules for the caller (`preview_smart_rules`).
#[utoipa::path(post, path = "/rules/preview", operation_id = "collections_preview_rules", tag = "collections",
    request_body = RulesForm, responses((status = 200, body = Preview)))]
pub(crate) async fn preview(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Json(form): Json<RulesForm>,
) -> Result<Json<Preview>, ApiError> {
    let svc = service(&state);
    let json = form_json(&form)?;
    let rules: Value = serde_json::from_str(&json).unwrap_or(Value::Null);
    let errors = rules::validate(&rules).err().unwrap_or_default();
    let (count, items) = if errors.is_empty() {
        let ids = svc.smart_ids(Some(&p), Some(&json), Some(10), None).await?;
        (
            svc.smart_count(Some(&p), Some(&json)).await?,
            cards(&state, &p, &ids).await?,
        )
    } else {
        (0, Vec::new())
    };
    Ok(Json(Preview {
        rules,
        errors,
        count,
        items,
    }))
}

/// A sidebar section.
#[derive(Debug, Serialize, ToSchema)]
pub struct SectionBody {
    pub id: Uuid,
    pub name: String,
    pub sidebar_icon: Option<String>,
    pub exclusive: bool,
    /// Items the caller may see (no `limit` cap).
    pub count: u64,
}

/// The caller's pinned sections with their counts (the sidebar).
#[utoipa::path(get, path = "/sections", operation_id = "collections_list_sections", tag = "collections",
    responses((status = 200, body = Vec<SectionBody>)))]
pub(crate) async fn list_sections(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
) -> Result<Json<Vec<SectionBody>>, ApiError> {
    let sections = service(&state).sections(&p).await?;
    Ok(Json(
        sections
            .into_iter()
            .map(|s| SectionBody {
                id: s.view.id,
                name: s.view.name,
                sidebar_icon: s.view.sidebar_icon,
                exclusive: s.view.exclusive,
                count: s.count,
            })
            .collect(),
    ))
}

/// A section preset to add.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SectionCreate {
    pub preset: String,
}

/// Adds a section from a preset, or returns the caller's pinned section of
/// that name (`SectionLive.New`).
#[utoipa::path(post, path = "/sections", operation_id = "collections_add_section", tag = "collections",
    request_body = SectionCreate,
    responses((status = 200, body = CollectionBody), (status = 422, description = "Unknown preset")))]
pub(crate) async fn add_section(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Json(body): Json<SectionCreate>,
) -> Result<Json<CollectionBody>, ApiError> {
    let svc = service(&state);
    let view = svc.add_section_preset(&p, &body.preset).await?;
    Ok(Json(CollectionBody::new(&svc, p.user_id, view)))
}

/// The section presets.
#[utoipa::path(get, path = "/sections/presets", operation_id = "collections_list_section_presets", tag = "collections",
    responses((status = 200, body = Vec<SectionPreset>)))]
pub(crate) async fn section_presets(CurrentUser(_p): CurrentUser) -> Json<Vec<SectionPreset>> {
    Json(presets::sections())
}

/// A section page's header.
#[derive(Debug, Serialize, ToSchema)]
pub struct SectionPage {
    pub collection: CollectionBody,
    /// The rules cannot be read: the page shows an editable error state.
    pub rules_error: bool,
}

/// A smart collection the caller can see, as a section page. A manual or
/// unknown one is 404 ("That section is no longer available.").
#[utoipa::path(get, path = "/sections/{id}", operation_id = "collections_get_section", tag = "collections",
    params(("id" = String, Path)),
    responses((status = 200, body = SectionPage), (status = 404, description = "Not found")))]
pub(crate) async fn section(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
) -> Result<Json<SectionPage>, ApiError> {
    let svc = service(&state);
    let (view, predicate) = svc.section(&p, parse_id(&id)?).await?;
    Ok(Json(SectionPage {
        collection: CollectionBody::new(&svc, p.user_id, view),
        rules_error: predicate.is_none(),
    }))
}

/// The section settings form.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SectionPatch {
    pub name: String,
    pub sidebar_icon: Option<String>,
    #[serde(default)]
    pub exclusive: bool,
}

/// Saves a section's name, icon and exclusivity (only when eligible).
#[utoipa::path(patch, path = "/sections/{id}", operation_id = "collections_update_section", tag = "collections",
    params(("id" = String, Path)), request_body = SectionPatch,
    responses((status = 200, body = CollectionBody), (status = 403, description = "Not the owner"),
        (status = 404, description = "Not found"), (status = 422, description = "Invalid")))]
pub(crate) async fn update_section(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Json(body): Json<SectionPatch>,
) -> Result<Json<CollectionBody>, ApiError> {
    let svc = service(&state);
    let view = svc
        .update_section(
            &p,
            parse_id(&id)?,
            body.name,
            body.sidebar_icon,
            body.exclusive,
        )
        .await?;
    Ok(Json(CollectionBody::new(&svc, p.user_id, view)))
}

/// The section listing's parameters (the library listing's, without
/// `type` and `library`).
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct SectionItemsParams {
    q: Option<String>,
    #[param(value_type = Option<Status>)]
    progress: Option<String>,
    #[param(value_type = Option<bool>)]
    monitored: Option<String>,
    #[param(value_type = Option<Quality>)]
    quality: Option<String>,
    #[param(value_type = Option<SortKey>)]
    sort: Option<String>,
    offset: Option<usize>,
    limit: Option<usize>,
}

/// The section's items: the `/movies` listing over its rules, movies and
/// shows together, never excluding what exclusive sections claim.
#[utoipa::path(get, path = "/sections/{id}/items", operation_id = "collections_list_section_items", tag = "collections",
    params(("id" = String, Path), SectionItemsParams),
    responses((status = 200, body = ListingPage), (status = 404, description = "Not found")))]
pub(crate) async fn section_items(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(id): Path<String>,
    Query(params): Query<SectionItemsParams>,
) -> Result<Json<ListingPage>, ApiError> {
    let mut q = ListingQuery::new(MediaKind::Movie);
    q.q = params.q.unwrap_or_default();
    q.progress = params.progress.as_deref().and_then(Status::parse_filter);
    q.monitored = match params.monitored.as_deref() {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    };
    q.quality = params.quality.as_deref().and_then(Quality::parse);
    q.sort = params
        .sort
        .as_deref()
        .map_or(SortKey::TitleAsc, SortKey::parse_or_default);
    q.offset = params.offset.unwrap_or(0);
    q.limit = params.limit.unwrap_or(ListingQuery::DEFAULT_LIMIT);
    Ok(Json(
        service(&state)
            .section_listing(&p, parse_id(&id)?, q)
            .await?,
    ))
}

/// Whether an item is in the caller's favorites.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = CollectionsFavorite)]
pub(crate) struct Favorite {
    favorite: bool,
}

/// Adds the item to the caller's favorites, or removes it when it is there;
/// answers the new state.
#[utoipa::path(post, path = "/favorites/{media_item_id}/toggle", operation_id = "collections_toggle_favorite", tag = "collections",
    params(("media_item_id" = String, Path)),
    responses(
        (status = 200, body = Favorite),
        (status = 404, description = "No such item, or hidden from the caller")
    ))]
pub(crate) async fn toggle_favorite(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(media_item_id): Path<String>,
) -> Result<Json<Favorite>, ApiError> {
    let id = Uuid::parse_str(&media_item_id).map_err(|_| CollectionsError::ItemNotFound)?;
    let favorite = service(&state).toggle_favorite(&p, id).await?;
    Ok(Json(Favorite { favorite }))
}

/// The caller's own and shared manual collections holding the item.
#[utoipa::path(get, path = "/for-item/{media_item_id}", operation_id = "collections_list_for_item", tag = "collections",
    params(("media_item_id" = String, Path)),
    responses((status = 200, body = Vec<CollectionBody>)))]
pub(crate) async fn for_item(
    State(state): State<AppState>,
    CurrentUser(p): CurrentUser,
    Path(media_item_id): Path<String>,
) -> Result<Json<Vec<CollectionBody>>, ApiError> {
    let svc = service(&state);
    let Ok(item) = Uuid::parse_str(&media_item_id) else {
        return Ok(Json(Vec::new()));
    };
    let views = svc.collections_for_item(&p, item).await?;
    Ok(Json(
        views
            .into_iter()
            .map(|v| CollectionBody::new(&svc, p.user_id, v))
            .collect(),
    ))
}
