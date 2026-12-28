//! Path mappings CRUD and the remote→local rewrite/suggestion helpers
//! (`Mydia.Settings.PathMappingConfig`, `Mydia.Library.PathMapping`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use mydia_config::ConfigValidator;
use mydia_core::paths;
use mydia_db::types::{DbUuid, UtcSeconds};
use sea_orm::{ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use uuid::Uuid;

use crate::entities::path_mapping_configs;
use crate::error::DownloadsError;
use crate::model::{PathMappingInput, PathMappingView};
use crate::service::Downloads;

#[cfg(target_os = "linux")]
const VIRTUAL_FILESYSTEMS: &[&str] = &[
    "proc",
    "sysfs",
    "tmpfs",
    "devtmpfs",
    "devpts",
    "cgroup",
    "cgroup2",
    "mqueue",
    "securityfs",
    "pstore",
    "bpf",
    "debugfs",
    "tracefs",
    "configfs",
    "fusectl",
    "hugetlbfs",
    "autofs",
    "binfmt_misc",
    "ramfs",
    "rpc_pipefs",
    "nsfs",
];
#[cfg(target_os = "linux")]
const SYSTEM_PREFIXES: &[&str] = &[
    "/proc", "/sys", "/dev", "/run", "/etc", "/boot", "/usr", "/bin", "/sbin", "/lib", "/var",
];

pub const RUNTIME_PATH_MAPPING_PREFIX: &str = "runtime::path_mapping::";

/// Normalizes a prefix: trim, use `/` separators (a Windows local prefix
/// may be typed with `\`) and strip trailing slashes, except from a root
/// (`/`, or `D:/` on Windows).
pub fn normalize_prefix(value: &str) -> String {
    let stored = paths::to_stored(Path::new(value.trim()));
    let trimmed = stored.trim_end_matches('/');
    if trimmed.is_empty() && !stored.is_empty() {
        "/".to_owned()
    } else if trimmed.len() == 2 && trimmed.ends_with(':') && stored.len() > 2 {
        format!("{trimmed}/")
    } else {
        trimmed.to_owned()
    }
}

fn absolute_prefix(value: &str) -> bool {
    paths::split_root(value).is_some()
}

fn has_traversal(value: &str) -> bool {
    value.split('/').any(|part| part == "..")
}

/// Whether the prefix is only a root (`/`, or `D:/` on Windows), which would
/// match every path the client reports. Elixir also refused a single folder,
/// but `/downloads` is where most containers put their downloads. A Windows
/// share (`//nas/share`) is a folder here; `/.` is still the root.
fn is_root(value: &str) -> bool {
    let mut folders = value
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".");
    match (folders.next(), folders.next()) {
        (None, _) => true,
        (Some(only), None) => cfg!(windows) && only.len() == 2 && only.ends_with(':'),
        _ => false,
    }
}

fn validate_prefixes(remote: &str, local: &str) -> Result<(), DownloadsError> {
    if remote.is_empty() {
        return Err(DownloadsError::invalid("remote_prefix can't be blank"));
    }
    if local.is_empty() {
        return Err(DownloadsError::invalid("local_prefix can't be blank"));
    }
    for (field, value) in [("remote_prefix", remote), ("local_prefix", local)] {
        if !absolute_prefix(value) {
            return Err(DownloadsError::invalid(format!(
                "{field} must be an absolute path (start with /)"
            )));
        }
        if has_traversal(value) {
            return Err(DownloadsError::invalid(format!(
                "{field} must not contain '..' segments"
            )));
        }
    }
    if is_root(remote) {
        return Err(DownloadsError::invalid(
            "remote_prefix must be a folder, not the filesystem root (e.g. /downloads)",
        ));
    }
    if remote == local {
        return Err(DownloadsError::invalid(
            "local_prefix must differ from the remote prefix",
        ));
    }
    Ok(())
}

fn view_from_model(model: path_mapping_configs::Model) -> PathMappingView {
    PathMappingView {
        id: model.id.0.to_string(),
        remote_prefix: model.remote_prefix,
        local_prefix: model.local_prefix,
        runtime: false,
        updated_by_id: model.updated_by_id.map(|id| id.0),
        inserted_at: Some(model.inserted_at.get()),
        updated_at: Some(model.updated_at.get()),
    }
}

/// One schema field and the changeset message it failed with.
type MappingFieldError = (&'static str, String);

fn yaml_mapping_value<'a>(
    map: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Option<&'a serde_json::Value> {
    map.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v)
}

fn yaml_mapping_string(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>, &'static str> {
    match yaml_mapping_value(map, key) {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(value)) => {
            if value.is_empty() {
                Ok(None)
            } else {
                Ok(Some(value.clone()))
            }
        }
        Some(_) => Err("is invalid"),
    }
}

fn ensure_mapping_error(errors: &mut Vec<MappingFieldError>, field: &'static str, message: &str) {
    if !errors.iter().any(|(existing, _)| *existing == field) {
        errors.push((field, message.to_owned()));
    }
}

/// Casts and validates one declared path mapping like
/// `Mydia.Config.Schema.PathMappingChangeset.changeset/2`. Collects every
/// field error.
fn cast_declared_mapping(
    remote_raw: Option<String>,
    local_raw: Option<String>,
    errors: &mut Vec<MappingFieldError>,
) -> Option<(String, String)> {
    let normalize = |errors: &mut Vec<MappingFieldError>,
                     field: &'static str,
                     raw: Option<String>|
     -> Option<String> {
        match raw.map(|value| normalize_prefix(&value)) {
            Some(normalized) if !normalized.is_empty() => Some(normalized),
            _ => {
                ensure_mapping_error(errors, field, "can't be blank");
                None
            }
        }
    };
    let remote = normalize(errors, "remote_prefix", remote_raw);
    let local = normalize(errors, "local_prefix", local_raw);

    if let Some(value) = &remote {
        if !absolute_prefix(value) {
            errors.push((
                "remote_prefix",
                "must be an absolute path (start with /)".to_owned(),
            ));
        }
        if has_traversal(value) {
            errors.push(("remote_prefix", "must not contain '..' segments".to_owned()));
        }
        if is_root(value) {
            errors.push((
                "remote_prefix",
                "must be a folder, not the filesystem root (e.g. /downloads)".to_owned(),
            ));
        }
    }
    if let Some(value) = &local {
        if !absolute_prefix(value) {
            errors.push((
                "local_prefix",
                "must be an absolute path (start with /)".to_owned(),
            ));
        }
        if has_traversal(value) {
            errors.push(("local_prefix", "must not contain '..' segments".to_owned()));
        }
    }
    if let (Some(remote), Some(local)) = (&remote, &local)
        && remote == local
    {
        errors.push((
            "local_prefix",
            "must differ from the remote prefix".to_owned(),
        ));
    }

    if errors.is_empty() {
        Some((remote?, local?))
    } else {
        None
    }
}

fn mapping_view(remote: String, local: String) -> PathMappingView {
    PathMappingView {
        id: format!("{RUNTIME_PATH_MAPPING_PREFIX}{remote}"),
        remote_prefix: remote,
        local_prefix: local,
        runtime: true,
        updated_by_id: None,
        inserted_at: None,
        updated_at: None,
    }
}

/// `path_mappings:` YAML entries, run through the same schema cast.
fn yaml_mappings(config: &mydia_config::Config, errors: &mut Vec<String>) -> Vec<PathMappingView> {
    let Some(raw_value) = config.yaml_raw("path_mappings") else {
        return Vec::new();
    };
    let source = format!("YAML file {}", config.config_file().display());
    let serde_json::Value::Array(items) = raw_value else {
        errors.push(format!("`path_mappings` in {source}: is invalid"));
        return Vec::new();
    };
    let mut mappings = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let entry_key = format!("path_mappings[{index}]");
        let serde_json::Value::Object(map) = item else {
            errors.push(format!("`{entry_key}` in {source}: must be a map"));
            continue;
        };
        let mut field_errors: Vec<MappingFieldError> = Vec::new();
        let remote_raw = match yaml_mapping_string(map, "remote_prefix") {
            Ok(value) => value,
            Err(message) => {
                field_errors.push(("remote_prefix", message.to_owned()));
                None
            }
        };
        let local_raw = match yaml_mapping_string(map, "local_prefix") {
            Ok(value) => value,
            Err(message) => {
                field_errors.push(("local_prefix", message.to_owned()));
                None
            }
        };
        match cast_declared_mapping(remote_raw, local_raw, &mut field_errors) {
            Some((remote, local)) if field_errors.is_empty() => {
                mappings.push(mapping_view(remote, local));
            }
            _ => {
                for (field, message) in field_errors {
                    errors.push(format!("`{entry_key}.{field}` in {source}: {message}"));
                }
            }
        }
    }
    mappings
}

fn env_mapping_key(index: &str, field: &str) -> String {
    let suffix = match field {
        "remote_prefix" => "REMOTE",
        "local_prefix" => "LOCAL",
        other => return format!("PATH_MAPPING_{index}_{}", other.to_ascii_uppercase()),
    };
    format!("PATH_MAPPING_{index}_{suffix}")
}

/// `PATH_MAPPING_<N>_*` declarations, run through the same schema cast.
fn env_mappings(config: &mydia_config::Config, errors: &mut Vec<String>) -> Vec<PathMappingView> {
    let env = config.env_with_prefix("PATH_MAPPING_");
    let mut indices = BTreeSet::<String>::new();
    for key in env.keys() {
        if let Some(rest) = key.strip_prefix("PATH_MAPPING_")
            && let Some(index) = rest.strip_suffix("_REMOTE")
            && !index.is_empty()
        {
            indices.insert(index.to_owned());
        }
    }
    let source = "the environment";
    let mut mappings = Vec::new();
    for index in indices {
        let remote_raw = env
            .get(&format!("PATH_MAPPING_{index}_REMOTE"))
            .filter(|value| !value.is_empty())
            .cloned();
        let local_raw = env
            .get(&format!("PATH_MAPPING_{index}_LOCAL"))
            .filter(|value| !value.is_empty())
            .cloned();
        if remote_raw.is_none() && local_raw.is_none() {
            continue;
        }
        let mut field_errors: Vec<MappingFieldError> = Vec::new();
        match cast_declared_mapping(remote_raw, local_raw, &mut field_errors) {
            Some((remote, local)) if field_errors.is_empty() => {
                mappings.push(mapping_view(remote, local));
            }
            _ => {
                for (field, message) in field_errors {
                    errors.push(format!(
                        "`{}` in {source}: {message}",
                        env_mapping_key(&index, field)
                    ));
                }
            }
        }
    }
    mappings
}

fn declared_mappings(
    config: &mydia_config::Config,
) -> Result<Vec<PathMappingView>, mydia_config::ConfigError> {
    let mut errors = Vec::new();
    let mut mappings = yaml_mappings(config, &mut errors);
    mappings.extend(env_mappings(config, &mut errors));
    if errors.is_empty() {
        Ok(mappings)
    } else {
        Err(mydia_config::ConfigError::Section {
            section: "path_mappings".to_owned(),
            message: errors.join("; "),
        })
    }
}

/// Validates the YAML `path_mappings:` list and `PATH_MAPPING_<N>_*`
/// declarations like `Mydia.Config.Schema.PathMappingChangeset`, refusing
/// config load on the changeset errors.
pub fn validate_declared_path_mappings(
    config: &mydia_config::Config,
) -> Result<(), mydia_config::ConfigError> {
    declared_mappings(config).map(|_| ())
}

/// The configuration validators this slice contributes to boot and config
/// reload.
pub fn config_validators() -> Vec<ConfigValidator> {
    vec![validate_declared_path_mappings]
}

fn runtime_mappings(
    downloads: &Downloads,
) -> Result<Vec<PathMappingView>, mydia_config::ConfigError> {
    declared_mappings(&downloads.config.current())
}

impl Downloads {
    /// `Settings.list_path_mapping_configs/1`: DB rows merged with env
    /// declarations (DB shadows same remote prefix), longest prefix first.
    pub async fn list_path_mappings(&self) -> Result<Vec<PathMappingView>, DownloadsError> {
        let rows = path_mapping_configs::Entity::find()
            .all(self.db.conn())
            .await?;
        let db: Vec<PathMappingView> = rows.into_iter().map(view_from_model).collect();
        let existing: std::collections::HashSet<String> = db
            .iter()
            .map(|mapping| mapping.remote_prefix.clone())
            .collect();
        let mut all = db;
        let runtime =
            runtime_mappings(self).map_err(|error| DownloadsError::invalid(error.to_string()))?;
        for mapping in runtime {
            if !existing.contains(&mapping.remote_prefix) {
                all.push(mapping);
            }
        }
        all.sort_by_key(|mapping| std::cmp::Reverse(mapping.remote_prefix.len()));
        Ok(all)
    }

    /// `Settings.get_path_mapping_config!/2`.
    pub async fn get_path_mapping(&self, id: &str) -> Result<PathMappingView, DownloadsError> {
        if let Some(remote) = id.strip_prefix(RUNTIME_PATH_MAPPING_PREFIX) {
            return self
                .list_path_mappings()
                .await?
                .into_iter()
                .find(|mapping| mapping.runtime && mapping.remote_prefix == remote)
                .ok_or_else(|| DownloadsError::not_found("Path mapping"));
        }
        let uuid =
            Uuid::parse_str(id).map_err(|_| DownloadsError::invalid("Invalid path mapping ID"))?;
        let row = path_mapping_configs::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| DownloadsError::not_found("Path mapping"))?;
        Ok(view_from_model(row))
    }

    async fn ensure_unique_remote_prefix(
        &self,
        remote_prefix: &str,
        except_id: Option<Uuid>,
    ) -> Result<(), DownloadsError> {
        let rows = path_mapping_configs::Entity::find()
            .filter(path_mapping_configs::Column::RemotePrefix.eq(remote_prefix))
            .all(self.db.conn())
            .await?;
        if rows
            .iter()
            .any(|row| except_id.is_none_or(|id| row.id.0 != id))
        {
            return Err(DownloadsError::conflict(
                "remote_prefix has already been taken",
            ));
        }
        Ok(())
    }

    async fn write_path_mapping(
        &self,
        remote: String,
        local: String,
    ) -> Result<PathMappingView, DownloadsError> {
        validate_prefixes(&remote, &local)?;
        let now = UtcSeconds::new(self.now());
        let active = path_mapping_configs::ActiveModel {
            id: Set(DbUuid(Uuid::new_v4())),
            remote_prefix: Set(remote),
            local_prefix: Set(local),
            updated_by_id: Set(None),
            inserted_at: Set(now),
            updated_at: Set(now),
        };
        let inserted = active.insert(self.db.conn()).await?;
        Ok(view_from_model(inserted))
    }

    pub async fn create_path_mapping(
        &self,
        input: PathMappingInput,
    ) -> Result<PathMappingView, DownloadsError> {
        let remote = normalize_prefix(input.remote_prefix.as_deref().unwrap_or(""));
        let local = normalize_prefix(input.local_prefix.as_deref().unwrap_or(""));
        if remote.is_empty() {
            return Err(DownloadsError::invalid("remote_prefix can't be blank"));
        }
        if local.is_empty() {
            return Err(DownloadsError::invalid("local_prefix can't be blank"));
        }
        validate_prefixes(&remote, &local)?;
        self.ensure_unique_remote_prefix(&remote, None).await?;
        self.write_path_mapping(remote, local).await
    }

    pub async fn update_path_mapping(
        &self,
        id: &str,
        input: PathMappingInput,
    ) -> Result<PathMappingView, DownloadsError> {
        if id.starts_with(RUNTIME_PATH_MAPPING_PREFIX) {
            return Err(DownloadsError::invalid(
                "This mapping is configured via environment variables and is read-only in the UI.",
            ));
        }
        let uuid =
            Uuid::parse_str(id).map_err(|_| DownloadsError::invalid("Invalid path mapping ID"))?;
        let row = path_mapping_configs::Entity::find_by_id(DbUuid(uuid))
            .one(self.db.conn())
            .await?
            .ok_or_else(|| DownloadsError::not_found("Path mapping"))?;
        let remote = input
            .remote_prefix
            .as_deref()
            .map_or_else(|| row.remote_prefix.clone(), normalize_prefix);
        let local = input
            .local_prefix
            .as_deref()
            .map_or_else(|| row.local_prefix.clone(), normalize_prefix);
        validate_prefixes(&remote, &local)?;
        self.ensure_unique_remote_prefix(&remote, Some(uuid))
            .await?;
        let mut active = sea_orm::IntoActiveModel::into_active_model(row);
        active.remote_prefix = Set(remote);
        active.local_prefix = Set(local);
        active.updated_at = Set(UtcSeconds::new(self.now()));
        let updated = active.update(self.db.conn()).await?;
        Ok(view_from_model(updated))
    }

    pub async fn delete_path_mapping(&self, id: &str) -> Result<(), DownloadsError> {
        if id.starts_with(RUNTIME_PATH_MAPPING_PREFIX) {
            return Err(DownloadsError::invalid(
                "This mapping is configured via environment variables and is read-only in the UI.",
            ));
        }
        let uuid =
            Uuid::parse_str(id).map_err(|_| DownloadsError::invalid("Invalid path mapping ID"))?;
        let result = path_mapping_configs::Entity::delete_by_id(DbUuid(uuid))
            .exec(self.db.conn())
            .await?;
        if result.rows_affected == 0 {
            return Err(DownloadsError::not_found("Path mapping"));
        }
        Ok(())
    }

    /// Suggestion roots: `MYDIA_PATH_MAPPING_ROOTS` from the config layers,
    /// else the data mounts detected from `/proc/mounts`, intersected with
    /// the configured library top-level directories
    /// (`Mydia.Library.MountRoots.detect/0`).
    pub async fn suggestion_roots(&self) -> Vec<String> {
        let raw = self
            .config
            .current()
            .env_with_prefix("MYDIA_PATH_MAPPING_ROOTS")
            .get("MYDIA_PATH_MAPPING_ROOTS")
            .cloned();
        let library_paths = match self.library_paths.get() {
            Some(paths) => match paths.list().await {
                Ok(paths) => paths.into_iter().map(|path| path.path).collect(),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "Library paths unavailable; no path mapping suggestion roots"
                    );
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        search_roots(raw.as_deref(), &library_paths)
    }

    /// `PathMapping.rewrite/1`: longest matching remote prefix wins; a rewrite
    /// escaping its local prefix returns the original path.
    pub async fn rewrite_path(&self, path: &str) -> Result<String, DownloadsError> {
        let mappings = self.list_path_mappings().await?;
        for mapping in &mappings {
            if under_prefix(path, &mapping.remote_prefix) {
                return Ok(apply_mapping(
                    path,
                    &mapping.remote_prefix,
                    &mapping.local_prefix,
                ));
            }
        }
        Ok(path.to_owned())
    }

    /// Distinct reported paths of downloads that failed with a
    /// `path_mapping_mismatch` (`History.list_failed_remote_paths/0`).
    pub async fn list_failed_remote_paths(&self) -> Result<Vec<String>, DownloadsError> {
        use crate::entities::downloads;
        use sea_orm::QuerySelect as _;
        let rows = downloads::Entity::find()
            .filter(downloads::Column::ImportFailedAt.is_not_null())
            .filter(downloads::Column::ImportFailureReason.eq("path_mapping_mismatch"))
            .filter(downloads::Column::ImportReportedPath.is_not_null())
            .column(downloads::Column::ImportReportedPath)
            .distinct()
            .all(self.db.conn())
            .await?;
        let mut paths: Vec<String> = rows
            .into_iter()
            .filter_map(|row| row.import_reported_path)
            .collect();
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    /// `DownloadsLive.PathMappingIssues.retry_under_prefix/1`: re-enqueue
    /// every failed mismatch download whose reported path is under
    /// `remote_prefix`, clearing its import-failure fields first. Returns how
    /// many downloads were retried.
    pub async fn retry_path_mapping_mismatches(
        &self,
        remote_prefix: &str,
    ) -> Result<usize, DownloadsError> {
        let rows = self
            .list_path_mapping_mismatches_under_prefix(remote_prefix)
            .await?;
        let mut count = 0;
        for row in rows {
            let id = row.id.0;
            match self.requeue_import(row).await {
                Ok(_) => count += 1,
                Err(error) => {
                    tracing::warn!(download_id = %id, %error, "Could not retry the import");
                }
            }
        }
        Ok(count)
    }
}

pub fn under_prefix(path: &str, prefix: &str) -> bool {
    path == prefix || path.starts_with(&format!("{prefix}/"))
}

fn apply_mapping(path: &str, remote: &str, local: &str) -> String {
    let joined = if local.ends_with('/') {
        format!("{}{}", local, path[remote.len()..].trim_start_matches('/'))
    } else {
        format!("{}{}", local, &path[remote.len()..])
    };
    let Some(candidate) = paths::expand(&joined) else {
        return path.to_owned();
    };
    let under_local = if local.ends_with('/') {
        candidate.starts_with(local)
    } else {
        under_prefix(&candidate, local)
    };
    if under_local {
        candidate
    } else {
        path.to_owned()
    }
}

/// Default suggestion roots: data-like mounts from `/proc/mounts` whose
/// top-level directory matches a configured library path's top-level
/// directory (`Mydia.Library.MountRoots.detect/0`). An explicit
/// `MYDIA_PATH_MAPPING_ROOTS` setting overrides detection (Elixir's
/// `:path_mapping_roots` test config).
#[must_use]
pub fn search_roots(override_roots: Option<&str>, library_paths: &[String]) -> Vec<String> {
    if let Some(raw) = override_roots {
        let roots: Vec<String> = raw
            .split(',')
            .map(str::trim)
            .filter(|root| !root.is_empty())
            .map(str::to_owned)
            .collect();
        if !roots.is_empty() {
            return roots;
        }
    }
    mount_roots(library_paths)
}

/// No mount table off Linux: no roots are detected.
// SIMPLIFIED(path_mapping): no mount table off Linux; a full port reads
// getmntinfo (macOS) / GetLogicalDriveStrings (Windows).
#[cfg(not(target_os = "linux"))]
fn mount_roots(_library_paths: &[String]) -> Vec<String> {
    Vec::new()
}

/// Data-like mount points from `/proc/mounts`, intersected with the
/// top-level directories of `library_paths`.
#[cfg(target_os = "linux")]
fn mount_roots(library_paths: &[String]) -> Vec<String> {
    let Ok(contents) = std::fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };
    detect_roots(&contents, library_paths, Path::is_dir)
}

#[cfg(target_os = "linux")]
fn detect_roots(
    contents: &str,
    library_paths: &[String],
    is_dir: impl Fn(&Path) -> bool,
) -> Vec<String> {
    let library_tops: BTreeSet<String> = library_paths.iter().map(|path| top_level(path)).collect();
    if library_tops.is_empty() {
        return Vec::new();
    }
    let mut roots = Vec::new();
    for line in contents.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 3 {
            continue;
        }
        let mount_point = unescape_octal(fields[1]);
        let fstype = fields[2];
        if VIRTUAL_FILESYSTEMS.contains(&fstype)
            || mount_point == "/"
            || SYSTEM_PREFIXES
                .iter()
                .any(|prefix| under_prefix(&mount_point, prefix))
            || !library_tops.contains(&top_level(&mount_point))
        {
            continue;
        }
        if !roots.contains(&mount_point) && is_dir(Path::new(&mount_point)) {
            roots.push(mount_point);
        }
    }
    roots
}

/// `MountRoots.top_level/1`: `/data/media/tv` and `/data` both map to
/// `/data`.
#[cfg(target_os = "linux")]
fn top_level(path: &str) -> String {
    match path
        .strip_prefix('/')
        .and_then(|rest| rest.split('/').next())
    {
        Some(first) if !first.is_empty() => format!("/{first}"),
        _ => path.to_owned(),
    }
}

#[cfg(target_os = "linux")]
fn unescape_octal(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = String::with_capacity(value.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\'
            && index + 3 < bytes.len()
            && bytes[index + 1..=index + 3].iter().all(u8::is_ascii_digit)
        {
            let octal = std::str::from_utf8(&bytes[index + 1..=index + 3]).ok();
            if let Some(octal) = octal
                && let Ok(number) = u8::from_str_radix(octal, 8)
            {
                out.push(number as char);
                index += 4;
                continue;
            }
        }
        out.push(bytes[index] as char);
        index += 1;
    }
    out
}

/// Attributes recording a suggestion search (`PathMapping.suggestion_attrs/3`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestionAttrs {
    pub remote_prefix: Option<String>,
    pub local_prefix: Option<String>,
    pub searched_at: DateTime<Utc>,
}

pub fn suggestion_attrs(
    reported_path: &str,
    roots: &[String],
    now: DateTime<Utc>,
) -> SuggestionAttrs {
    match suggest(reported_path, roots, 20_000, Duration::from_secs(5)) {
        Some((remote, local)) => SuggestionAttrs {
            remote_prefix: Some(remote),
            local_prefix: Some(local),
            searched_at: now,
        },
        None => SuggestionAttrs {
            remote_prefix: None,
            local_prefix: None,
            searched_at: now,
        },
    }
}

/// `PathMapping.suggest/3`: suffix join first, then a bounded basename walk.
pub fn suggest(
    reported_path: &str,
    roots: &[String],
    max_dirs: usize,
    max_time: Duration,
) -> Option<(String, String)> {
    if !reported_path.starts_with('/') || has_traversal(reported_path) {
        return None;
    }
    if let Some(local_dir) = suffix_match(reported_path, roots) {
        return Some(mapping(reported_path, &local_dir));
    }
    let dir = walk_match(reported_path, roots, max_dirs, max_time)?;
    Some(mapping(reported_path, &dir))
}

fn trailing_slices(path: &str) -> Vec<String> {
    let segments: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let mut slices = Vec::with_capacity(segments.len());
    for n in (1..=segments.len()).rev() {
        slices.push(segments[segments.len() - n..].join("/"));
    }
    slices
}

fn suffix_match(reported_path: &str, roots: &[String]) -> Option<String> {
    for slice in trailing_slices(reported_path) {
        let mut candidates: Vec<PathBuf> = roots
            .iter()
            .map(|root| PathBuf::from(root).join(&slice))
            .filter(|path| path.is_dir())
            .collect();
        candidates.sort();
        candidates.dedup();
        match candidates.as_slice() {
            [single] => return Some(paths::to_stored(single)),
            [] => {}
            _ => return None,
        }
    }
    None
}

fn mapping(reported_path: &str, local_dir: &str) -> (String, String) {
    let remote = Path::new(reported_path)
        .parent()
        .map_or_else(|| "/".to_owned(), |p| p.to_string_lossy().into_owned());
    let local = paths::to_native(local_dir)
        .parent()
        .map_or_else(|| "/".to_owned(), paths::to_stored);
    (remote, local)
}

fn walk_match(
    reported_path: &str,
    roots: &[String],
    max_dirs: usize,
    max_time: Duration,
) -> Option<String> {
    let name = Path::new(reported_path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())?;
    let started = Instant::now();
    let mut budget = max_dirs;
    let mut found = Vec::new();
    for root in roots {
        if !find_dirs_named(
            Path::new(root),
            &name,
            6,
            &mut budget,
            started,
            max_time,
            &mut found,
        ) {
            return None;
        }
    }
    found.sort();
    found.dedup();
    match found.as_slice() {
        [single] => Some(single.clone()),
        _ => None,
    }
}

fn find_dirs_named(
    dir: &Path,
    name: &str,
    depth: i32,
    budget: &mut usize,
    started: Instant,
    max_time: Duration,
    found: &mut Vec<String>,
) -> bool {
    if depth < 0 {
        return true;
    }
    if *budget == 0 || started.elapsed() > max_time {
        return false;
    }
    *budget -= 1;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return true;
    };
    for entry in entries.flatten() {
        if *budget == 0 || started.elapsed() > max_time {
            return false;
        }
        let path = entry.path();
        if path.is_dir() {
            if entry.file_name().to_string_lossy() == name {
                found.push(paths::to_stored(&path));
            }
            if !find_dirs_named(&path, name, depth - 1, budget, started, max_time, found) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_validate_prefixes() {
        assert_eq!(
            normalize_prefix(" /downloads/complete/ "),
            "/downloads/complete"
        );
        assert!(validate_prefixes("/downloads/complete", "/data").is_ok());
        assert!(validate_prefixes("/downloads", "/data").is_ok());
        assert!(validate_prefixes("/", "/data").is_err());
        assert!(validate_prefixes("/downloads/complete", "/downloads/complete").is_err());
        assert!(validate_prefixes("/downloads/../etc", "/data").is_err());
        assert!(validate_prefixes("downloads/complete", "/data").is_err());
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn search_roots_empty_without_proc_mounts() {
        assert!(search_roots(None, &["/data".to_owned()]).is_empty());
    }

    #[test]
    fn search_roots_uses_explicit_override() {
        assert_eq!(
            search_roots(Some("/downloads, /media"), &[]),
            vec!["/downloads".to_owned(), "/media".to_owned()]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn search_roots_intersects_mounts_with_library_top_levels() {
        let mounts = "\
proc /proc proc rw 0 0
tmpfs /tmp tmpfs rw 0 0
/dev/sda1 /data ext4 rw 0 0
/dev/sdb1 /data/media ext4 rw 0 0
/dev/sdc1 /mnt/downloads ext4 rw 0 0
/dev/sdd1 /srv/library ext4 rw 0 0
/dev/sde1 /var/lib/media ext4 rw 0 0
";
        let library_paths = vec![
            "/data/media/movies".to_owned(),
            "/srv/library/tv".to_owned(),
        ];
        assert_eq!(
            detect_roots(mounts, &library_paths, |_| true),
            vec!["/data", "/data/media", "/srv/library"]
        );
        assert_eq!(
            detect_roots(mounts, &library_paths, |path| path
                != Path::new("/data/media")),
            vec!["/data", "/srv/library"]
        );
        assert!(detect_roots(mounts, &[], |_| true).is_empty());
    }

    #[test]
    fn rewrite_respects_longest_prefix_and_traversal() {
        assert_eq!(
            apply_mapping(
                "/downloads/complete/Movie.mkv",
                "/downloads/complete",
                "/data/torrents"
            ),
            "/data/torrents/Movie.mkv"
        );
        assert_eq!(
            apply_mapping(
                "/downloads/complete/../../etc/passwd",
                "/downloads/complete",
                "/data/torrents"
            ),
            "/downloads/complete/../../etc/passwd"
        );
        // A mapping whose local side is `/` applies (the root contains every
        // absolute rewrite).
        assert_eq!(
            apply_mapping("/downloads/complete/Movie.mkv", "/downloads/complete", "/"),
            "/Movie.mkv"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_share_can_be_mapped_but_not_a_drive() {
        assert!(validate_prefixes("//nas/share", "D:/media").is_ok());
        assert!(validate_prefixes("E:/", "D:/media").is_err());
    }

    /// A Windows local prefix (typed with backslashes) is stored with `/`
    /// and receives rewrites like a Unix one.
    #[cfg(windows)]
    #[test]
    fn mapping_accepts_windows_local_prefix() {
        let local = normalize_prefix(r"D:\Torrents\");
        assert_eq!(local, "D:/Torrents");
        assert!(validate_prefixes("/downloads/complete", &local).is_ok());
        assert_eq!(
            apply_mapping(
                "/downloads/complete/Movie.mkv",
                "/downloads/complete",
                &local
            ),
            "D:/Torrents/Movie.mkv"
        );
        assert_eq!(
            apply_mapping(
                "/downloads/complete/../../etc/passwd",
                "/downloads/complete",
                &local
            ),
            "/downloads/complete/../../etc/passwd"
        );
        assert_eq!(normalize_prefix("D:/"), "D:/");
        assert_eq!(
            apply_mapping(
                "/downloads/complete/Movie.mkv",
                "/downloads/complete",
                "D:/"
            ),
            "D:/Movie.mkv"
        );
    }

    #[test]
    fn suggestion_uses_suffix_join_then_walk() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("downloads/complete/Release")).unwrap();
        let roots = vec![root.path().to_string_lossy().into_owned()];
        let suggestion = suggest(
            "/remote/downloads/complete/Release",
            &roots,
            100,
            Duration::from_secs(5),
        );
        assert_eq!(
            suggestion,
            Some((
                "/remote/downloads/complete".to_owned(),
                format!("{}/downloads/complete", paths::to_stored(root.path()))
            ))
        );
    }
}
