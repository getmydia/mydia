//! Storage backends (`Mydia.Settings.StorageBackends`, `StorageBackend`):
//! the `storage_backends` table merged with the backends YAML
//! (`storage_backends:`) and the environment (`STORAGE_BACKEND_<N>_*`)
//! declare. The database wins by name; declared backends are read-only.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::sync::{Arc, LazyLock};

use mydia_config::Config;
use mydia_core::clock::Clock;
use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_db::{Db, DbError};
use regex::Regex;
use sea_orm::{
    ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
    Set,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::entities::storage_backends;

/// Elixir's schema default region.
pub const DEFAULT_REGION: &str = "us-east-1";
const BLANK: &str = "can't be blank";

/// What a client needs to reach a backend. `Debug` hides the secret.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct BackendConfig {
    pub name: String,
    pub endpoint: Option<String>,
    pub region: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub path_style: bool,
}

impl fmt::Debug for BackendConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackendConfig")
            .field("name", &self.name)
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("bucket", &self.bucket)
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &"**redacted**")
            .field("path_style", &self.path_style)
            .finish()
    }
}

impl BackendConfig {
    /// `StorageBackend.endpoint_url/1`: the endpoint without a trailing
    /// `/`, or AWS's regional endpoint when blank.
    pub fn endpoint_url(&self) -> String {
        match self.endpoint.as_deref() {
            None | Some("") => format!("https://s3.{}.amazonaws.com", self.region),
            Some(url) => url.trim_end_matches('/').to_owned(),
        }
    }
}

impl From<storage_backends::Model> for BackendConfig {
    fn from(m: storage_backends::Model) -> Self {
        Self {
            name: m.name,
            endpoint: m.endpoint,
            region: m.region,
            bucket: m.bucket,
            access_key_id: m.access_key_id,
            secret_access_key: m.secret_access_key,
            path_style: m.path_style,
        }
    }
}

/// A backend as the admin page lists it. The secret is never included.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BackendView {
    /// The row id, or `runtime::storage_backend::<name>` for a declared one.
    pub id: String,
    pub name: String,
    pub endpoint: Option<String>,
    pub region: String,
    pub bucket: String,
    pub access_key_id: String,
    pub path_style: bool,
    /// Declared by YAML or the environment (read-only).
    pub runtime: bool,
}

/// A create or update request. On update a blank or missing
/// `secret_access_key` keeps the stored one.
#[derive(Debug, Clone, Default, Deserialize, ToSchema)]
pub struct BackendInput {
    pub name: Option<String>,
    pub endpoint: Option<String>,
    pub region: Option<String>,
    pub bucket: Option<String>,
    pub access_key_id: Option<String>,
    pub secret_access_key: Option<String>,
    pub path_style: Option<bool>,
}

/// Errors from the storage backend service.
#[derive(Debug, thiserror::Error)]
pub enum BackendError {
    #[error(transparent)]
    Db(#[from] DbError),
    /// Changeset errors, by field, with Elixir's messages.
    #[error("invalid storage backend")]
    Invalid(BTreeMap<String, Vec<String>>),
    /// No stored backend has this id (declared backends included).
    #[error("That storage backend no longer exists")]
    NotFound,
    /// A declared backend cannot be changed.
    #[error("That storage backend cannot be edited")]
    ReadOnly,
    /// Library paths still point at it; the message is Elixir's reason.
    #[error("{0}")]
    InUse(String),
}

impl From<sea_orm::DbErr> for BackendError {
    fn from(err: sea_orm::DbErr) -> Self {
        BackendError::Db(DbError::Query(err))
    }
}

impl mydia_core::error::Classify for BackendError {
    fn kind(&self) -> mydia_core::error::ErrorKind {
        use mydia_core::error::ErrorKind;
        match self {
            BackendError::Db(e) => e.kind(),
            BackendError::Invalid(_) => ErrorKind::Invalid,
            BackendError::NotFound => ErrorKind::NotFound,
            BackendError::ReadOnly => ErrorKind::Forbidden,
            BackendError::InUse(_) => ErrorKind::Conflict,
        }
    }
}

/// `"runtime::storage_backend::<name>"` (`RuntimeConfig.build_runtime_id/2`).
pub fn runtime_id(name: &str) -> String {
    format!("runtime::storage_backend::{name}")
}

/// The backend service: the table plus the declared backends.
#[derive(Clone)]
pub struct StorageBackends {
    db: Db,
    clock: Arc<dyn Clock>,
    runtime: Arc<Vec<BackendConfig>>,
}

impl StorageBackends {
    pub fn new(db: Db, clock: Arc<dyn Clock>, config: &Config) -> Self {
        Self {
            db,
            clock,
            runtime: Arc::new(runtime_backends(config)),
        }
    }

    /// Over already-read declared backends.
    pub fn from_parts(db: Db, clock: Arc<dyn Clock>, runtime: Arc<Vec<BackendConfig>>) -> Self {
        Self { db, clock, runtime }
    }

    /// Uses `runtime` as the declared backends instead of the config's.
    #[must_use]
    pub fn with_runtime(mut self, runtime: Vec<BackendConfig>) -> Self {
        self.runtime = Arc::new(runtime);
        self
    }

    /// Stored backends by name, then declared ones whose name no row has
    /// (`list_storage_backends/0`).
    pub async fn list(&self) -> Result<Vec<BackendView>, BackendError> {
        let rows = storage_backends::Entity::find()
            .order_by_asc(storage_backends::Column::Name)
            .all(self.db.conn())
            .await?;
        let names: HashSet<String> = rows.iter().map(|r| r.name.clone()).collect();
        let mut out: Vec<BackendView> = rows
            .into_iter()
            .map(|m| BackendView {
                id: m.id.0.to_string(),
                name: m.name,
                endpoint: m.endpoint,
                region: m.region,
                bucket: m.bucket,
                access_key_id: m.access_key_id,
                path_style: m.path_style,
                runtime: false,
            })
            .collect();
        out.extend(
            self.runtime
                .iter()
                .filter(|b| !names.contains(&b.name))
                .map(|b| BackendView {
                    id: runtime_id(&b.name),
                    name: b.name.clone(),
                    endpoint: b.endpoint.clone(),
                    region: b.region.clone(),
                    bucket: b.bucket.clone(),
                    access_key_id: b.access_key_id.clone(),
                    path_style: b.path_style,
                    runtime: true,
                }),
        );
        Ok(out)
    }

    /// The connection settings of the backend named `name`, stored first
    /// (`get_storage_backend_by_name/1`).
    pub async fn config_by_name(&self, name: &str) -> Result<Option<BackendConfig>, BackendError> {
        if let Some(row) = storage_backends::Entity::find()
            .filter(storage_backends::Column::Name.eq(name))
            .one(self.db.conn())
            .await?
        {
            return Ok(Some(row.into()));
        }
        Ok(self.runtime.iter().find(|b| b.name == name).cloned())
    }

    /// The connection settings of the backend with this listing id.
    pub async fn config_by_id(&self, id: &str) -> Result<Option<BackendConfig>, BackendError> {
        if let Some(name) = id.strip_prefix("runtime::storage_backend::") {
            return Ok(self.runtime.iter().find(|b| b.name == name).cloned());
        }
        let Ok(uuid) = Uuid::parse_str(id) else {
            return Ok(None);
        };
        Ok(storage_backends::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .map(Into::into))
    }

    /// Whether any backend (stored or declared) is named `name`.
    pub async fn exists(&self, name: &str) -> Result<bool, BackendError> {
        Ok(self.config_by_name(name).await?.is_some())
    }

    /// Creates a backend (`create_storage_backend/1`).
    pub async fn create(
        &self,
        input: BackendInput,
        actor: Option<Uuid>,
    ) -> Result<BackendView, BackendError> {
        let fields = Fields::cast(input, None);
        fields.validate(&self.db, None).await?;
        let now = UtcSeconds::new(self.clock.now());
        let model = storage_backends::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            name: Set(fields.name.clone().unwrap_or_default()),
            endpoint: Set(fields.endpoint.clone()),
            region: Set(fields.region.clone().unwrap_or_default()),
            bucket: Set(fields.bucket.clone().unwrap_or_default()),
            access_key_id: Set(fields.access_key_id.clone().unwrap_or_default()),
            secret_access_key: Set(fields.secret_access_key.clone().unwrap_or_default()),
            path_style: Set(fields.path_style),
            updated_by_id: Set(actor.map(DbUuid)),
            inserted_at: Set(now),
            updated_at: Set(now),
        }
        .insert(self.db.conn())
        .await
        .map_err(|e| unique_violation(e, &fields))?;
        Ok(view(model))
    }

    /// Updates a stored backend (`update_storage_backend/2`). A declared
    /// one is [`BackendError::ReadOnly`].
    pub async fn update(
        &self,
        id: &str,
        input: BackendInput,
        actor: Option<Uuid>,
    ) -> Result<BackendView, BackendError> {
        let existing = self.editable(id).await?;
        let fields = Fields::cast(input, Some(&existing));
        fields.validate(&self.db, Some(existing.id.0)).await?;
        let mut model: storage_backends::ActiveModel = existing.into();
        model.name = Set(fields.name.clone().unwrap_or_default());
        model.endpoint = Set(fields.endpoint.clone());
        model.region = Set(fields.region.clone().unwrap_or_default());
        model.bucket = Set(fields.bucket.clone().unwrap_or_default());
        model.access_key_id = Set(fields.access_key_id.clone().unwrap_or_default());
        model.secret_access_key = Set(fields.secret_access_key.clone().unwrap_or_default());
        model.path_style = Set(fields.path_style);
        model.updated_by_id = Set(actor.map(DbUuid));
        model.updated_at = Set(UtcSeconds::new(self.clock.now()));
        let saved = model
            .update(self.db.conn())
            .await
            .map_err(|e| unique_violation(e, &fields))?;
        Ok(view(saved))
    }

    /// Deletes a stored backend unless a library path still points at it
    /// (`delete_storage_backend/1`). `library_roots` are the roots of every
    /// stored library path, disabled ones included.
    pub async fn delete(&self, id: &str, library_roots: &[String]) -> Result<String, BackendError> {
        let existing = self.editable(id).await?;
        let count = library_path_count(&existing.name, library_roots);
        if count > 0 {
            return Err(BackendError::InUse(format!(
                "it is still used by {count} library path(s); remove or move them first"
            )));
        }
        let result = storage_backends::Entity::delete_by_id(existing.id)
            .exec(self.db.conn())
            .await?;
        if result.rows_affected == 0 {
            return Err(BackendError::InUse("it no longer exists".to_owned()));
        }
        Ok(existing.name)
    }

    async fn editable(&self, id: &str) -> Result<storage_backends::Model, BackendError> {
        if id.starts_with("runtime::") {
            return Err(BackendError::ReadOnly);
        }
        let uuid = Uuid::parse_str(id).map_err(|_| BackendError::NotFound)?;
        storage_backends::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or(BackendError::NotFound)
    }
}

/// `s3://<name>` exactly, or anything under `s3://<name>/`.
fn library_path_count(name: &str, roots: &[String]) -> usize {
    let exact = format!("s3://{name}");
    let prefix = format!("{exact}/");
    roots
        .iter()
        .filter(|r| **r == exact || r.starts_with(&prefix))
        .count()
}

fn view(m: storage_backends::Model) -> BackendView {
    BackendView {
        id: m.id.0.to_string(),
        name: m.name,
        endpoint: m.endpoint,
        region: m.region,
        bucket: m.bucket,
        access_key_id: m.access_key_id,
        path_style: m.path_style,
        runtime: false,
    }
}

fn unique_violation(e: sea_orm::DbErr, fields: &Fields) -> BackendError {
    let text = e.to_string().to_lowercase();
    if text.contains("unique") || text.contains("duplicate") {
        let _ = fields;
        let mut errors = BTreeMap::new();
        errors.insert("name".to_owned(), vec!["has already been taken".to_owned()]);
        BackendError::Invalid(errors)
    } else {
        e.into()
    }
}

static NAME: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::unwrap_used, reason = "constant pattern")]
    Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9._-]*\z").unwrap()
});

static ENDPOINT: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(clippy::unwrap_used, reason = "constant pattern")]
    Regex::new(r"\Ahttps?://[^/\s@]+/?\z").unwrap()
});

/// The cast fields (Ecto: an empty string is nil).
struct Fields {
    name: Option<String>,
    endpoint: Option<String>,
    region: Option<String>,
    bucket: Option<String>,
    access_key_id: Option<String>,
    secret_access_key: Option<String>,
    path_style: bool,
}

fn nonblank(v: Option<String>) -> Option<String> {
    v.filter(|s| !s.trim().is_empty())
}

impl Fields {
    fn cast(input: BackendInput, existing: Option<&storage_backends::Model>) -> Self {
        let keep = |new: Option<String>, old: Option<String>| match new {
            Some(v) => nonblank(Some(v)),
            None => old,
        };
        match existing {
            None => Fields {
                name: nonblank(input.name),
                endpoint: nonblank(input.endpoint),
                region: match input.region {
                    Some(r) => nonblank(Some(r)),
                    None => Some(DEFAULT_REGION.to_owned()),
                },
                bucket: nonblank(input.bucket),
                access_key_id: nonblank(input.access_key_id),
                secret_access_key: nonblank(input.secret_access_key),
                path_style: input.path_style.unwrap_or(true),
            },
            Some(m) => Fields {
                name: keep(input.name, Some(m.name.clone())),
                endpoint: keep(input.endpoint, m.endpoint.clone()),
                region: keep(input.region, Some(m.region.clone())),
                bucket: keep(input.bucket, Some(m.bucket.clone())),
                access_key_id: keep(input.access_key_id, Some(m.access_key_id.clone())),
                // On edit a blank secret means "keep the stored one".
                secret_access_key: nonblank(input.secret_access_key)
                    .or_else(|| Some(m.secret_access_key.clone())),
                path_style: input.path_style.unwrap_or(m.path_style),
            },
        }
    }

    /// `StorageBackend.changeset/2` (required fields, name and endpoint
    /// formats, name length) plus the unique name check.
    async fn validate(&self, db: &Db, own_id: Option<Uuid>) -> Result<(), BackendError> {
        let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let add = |errors: &mut BTreeMap<String, Vec<String>>, field: &str, msg: &str| {
            errors
                .entry(field.to_owned())
                .or_default()
                .push(msg.to_owned());
        };
        for (field, value) in [
            ("name", &self.name),
            ("region", &self.region),
            ("bucket", &self.bucket),
            ("access_key_id", &self.access_key_id),
            ("secret_access_key", &self.secret_access_key),
        ] {
            if value.is_none() {
                add(&mut errors, field, BLANK);
            }
        }
        if let Some(name) = &self.name {
            if !NAME.is_match(name) {
                add(
                    &mut errors,
                    "name",
                    "use letters, digits, dot, dash or underscore",
                );
            }
            if name.chars().count() > 60 {
                add(&mut errors, "name", "should be at most 60 character(s)");
            }
        }
        if let Some(endpoint) = &self.endpoint
            && !ENDPOINT.is_match(endpoint)
        {
            add(&mut errors, "endpoint", "must be http(s)://host[:port]");
        }
        if !errors.contains_key("name")
            && let Some(name) = &self.name
        {
            let taken = storage_backends::Entity::find()
                .filter(storage_backends::Column::Name.eq(name.as_str()))
                .one(db.conn())
                .await?
                .is_some_and(|row| Some(row.id.0) != own_id);
            if taken {
                add(&mut errors, "name", "has already been taken");
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(BackendError::Invalid(errors))
        }
    }
}

/// One schema field and the changeset message it failed with.
type BackendFieldError = (&'static str, String);

/// Casts and validates one declared backend like
/// `Mydia.Config.Schema.storage_backend_changeset/2`. Collects every field
/// error.
fn cast_backend(fields: Fields) -> Result<BackendConfig, Vec<BackendFieldError>> {
    let mut errors: Vec<BackendFieldError> = Vec::new();
    for (field, value) in [
        ("name", &fields.name),
        ("bucket", &fields.bucket),
        ("access_key_id", &fields.access_key_id),
        ("secret_access_key", &fields.secret_access_key),
    ] {
        if value.as_deref().is_none_or(|v| v.trim().is_empty()) {
            errors.push((field, BLANK.to_owned()));
        }
    }
    if let Some(name) = fields.name.as_deref().filter(|n| !n.trim().is_empty()) {
        if !NAME.is_match(name) {
            errors.push((
                "name",
                "use letters, digits, dot, dash or underscore".to_owned(),
            ));
        }
        if name.chars().count() > 60 {
            errors.push(("name", "should be at most 60 character(s)".to_owned()));
        }
    }
    if let Some(endpoint) = fields.endpoint.as_deref().filter(|e| !e.trim().is_empty())
        && !ENDPOINT.is_match(endpoint)
    {
        errors.push(("endpoint", "must be http(s)://host[:port]".to_owned()));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(BackendConfig {
        name: fields.name.unwrap_or_default(),
        endpoint: fields.endpoint.filter(|e| !e.trim().is_empty()),
        region: fields
            .region
            .filter(|r| !r.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_REGION.to_owned()),
        bucket: fields.bucket.unwrap_or_default(),
        access_key_id: fields.access_key_id.unwrap_or_default(),
        secret_access_key: fields.secret_access_key.unwrap_or_default(),
        path_style: fields.path_style,
    })
}

fn push_entry_errors(
    errors: &mut Vec<String>,
    entry_key: &str,
    source: &str,
    field_errors: Vec<BackendFieldError>,
) {
    for (field, message) in field_errors {
        errors.push(format!("`{entry_key}.{field}` in {source}: {message}"));
    }
}

fn declared_backends(config: &Config) -> Result<Vec<BackendConfig>, mydia_config::ConfigError> {
    let mut errors = Vec::new();
    let mut out = yaml_entries(config, &mut errors);
    out.extend(env_entries(config, &mut errors));
    if errors.is_empty() {
        Ok(out)
    } else {
        Err(mydia_config::ConfigError::Section {
            section: "storage_backends".to_owned(),
            message: errors.join("; "),
        })
    }
}

/// Validates the YAML `storage_backends:` list and `STORAGE_BACKEND_<N>_*`
/// declarations like `Mydia.Config.Schema.storage_backend_changeset/2`,
/// refusing config load on the changeset errors.
pub fn validate_declared_storage_backends(
    config: &Config,
) -> Result<(), mydia_config::ConfigError> {
    declared_backends(config).map(|_| ())
}

/// The configuration validators this slice contributes to boot and config
/// reload.
pub fn config_validators() -> Vec<mydia_config::ConfigValidator> {
    vec![validate_declared_storage_backends]
}

/// Parse `storage_backends:` YAML entries and `STORAGE_BACKEND_<N>_*`
/// declarations, YAML first as Elixir's list merge appends env entries after
/// YAML. Config load already validated them; an invalid list yields no
/// declared backends.
pub fn runtime_backends(config: &Config) -> Vec<BackendConfig> {
    declared_backends(config).unwrap_or_else(|error| {
        tracing::error!(%error, "Invalid declared storage backends");
        Vec::new()
    })
}

/// `Loader.parse_boolean/1`.
fn parse_bool(raw: &str) -> Option<bool> {
    match raw {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

fn yaml_value<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn yaml_string(
    errors: &mut Vec<BackendFieldError>,
    map: &Map<String, Value>,
    key: &'static str,
) -> Option<String> {
    match yaml_value(map, key) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        None | Some(Value::Null | Value::String(_)) => None,
        Some(_) => {
            errors.push((key, "is invalid".to_owned()));
            None
        }
    }
}

fn yaml_path_style(errors: &mut Vec<BackendFieldError>, map: &Map<String, Value>) -> bool {
    let parsed = match yaml_value(map, "path_style") {
        None | Some(Value::Null) => return true,
        Some(Value::Bool(b)) => return *b,
        Some(Value::String(s)) => parse_bool(s),
        Some(_) => None,
    };
    if let Some(value) = parsed {
        value
    } else {
        errors.push(("path_style", "is invalid".to_owned()));
        true
    }
}

fn yaml_entries(config: &Config, errors: &mut Vec<String>) -> Vec<BackendConfig> {
    let Some(Value::Array(items)) = config.yaml_raw("storage_backends") else {
        return Vec::new();
    };
    let source = format!("YAML file {}", config.config_file().display());
    let mut out = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let entry_key = format!("storage_backends[{index}]");
        let Value::Object(map) = item else {
            errors.push(format!("`{entry_key}` in {source}: must be a map"));
            continue;
        };
        let mut field_errors = Vec::new();
        let fields = Fields {
            name: yaml_string(&mut field_errors, map, "name"),
            endpoint: yaml_string(&mut field_errors, map, "endpoint"),
            region: yaml_string(&mut field_errors, map, "region"),
            bucket: yaml_string(&mut field_errors, map, "bucket"),
            access_key_id: yaml_string(&mut field_errors, map, "access_key_id"),
            secret_access_key: yaml_string(&mut field_errors, map, "secret_access_key"),
            path_style: yaml_path_style(&mut field_errors, map),
        };
        match cast_backend(fields) {
            Ok(backend) if field_errors.is_empty() => out.push(backend),
            Ok(_) => push_entry_errors(errors, &entry_key, &source, field_errors),
            Err(cast_errors) => {
                field_errors.extend(cast_errors);
                push_entry_errors(errors, &entry_key, &source, field_errors);
            }
        }
    }
    out
}

/// `STORAGE_BACKEND_<N>_*` declarations, run through the same schema cast.
fn env_entries(config: &Config, errors: &mut Vec<String>) -> Vec<BackendConfig> {
    const PREFIX: &str = "STORAGE_BACKEND_";
    let env = config.env_with_prefix(PREFIX);
    let indices: BTreeSet<String> = env
        .keys()
        .filter_map(|k| k.strip_prefix(PREFIX))
        .filter_map(|rest| rest.strip_suffix("_NAME"))
        .map(str::to_owned)
        .collect();
    let source = "the environment";
    let mut out = Vec::new();
    for index in indices {
        let var = |suffix: &str| {
            env.get(&format!("{PREFIX}{index}_{suffix}"))
                .filter(|v| !v.is_empty())
                .cloned()
        };
        let fields = Fields {
            name: var("NAME"),
            endpoint: var("ENDPOINT"),
            region: var("REGION"),
            bucket: var("BUCKET"),
            access_key_id: var("ACCESS_KEY_ID"),
            secret_access_key: var("SECRET_ACCESS_KEY"),
            path_style: var("PATH_STYLE")
                .and_then(|v| parse_bool(&v))
                .unwrap_or(true),
        };
        match cast_backend(fields) {
            Ok(backend) => out.push(backend),
            Err(field_errors) => {
                for (field, message) in field_errors {
                    errors.push(format!(
                        "`STORAGE_BACKEND_{index}_{}` in {source}: {message}",
                        field.to_ascii_uppercase()
                    ));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_path_count_matches_exact_and_prefix_only() {
        let roots = vec![
            "s3://media".to_owned(),
            "s3://media/movies".to_owned(),
            "s3://media2/x".to_owned(),
            "/local".to_owned(),
        ];
        assert_eq!(library_path_count("media", &roots), 2);
        assert_eq!(library_path_count("med", &roots), 0);
    }

    #[test]
    fn endpoint_url_defaults_to_aws() {
        let mut b = BackendConfig {
            name: "m".into(),
            endpoint: None,
            region: "eu-west-1".into(),
            bucket: "b".into(),
            access_key_id: "a".into(),
            secret_access_key: "s".into(),
            path_style: true,
        };
        assert_eq!(b.endpoint_url(), "https://s3.eu-west-1.amazonaws.com");
        b.endpoint = Some("http://minio:9000/".into());
        assert_eq!(b.endpoint_url(), "http://minio:9000");
        assert!(!format!("{b:?}").contains("\"s\""));
    }
}
