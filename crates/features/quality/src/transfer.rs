//! Quality profiles from elsewhere: the curated presets
//! (`Mydia.Settings.QualityProfilePresets`) and import by URL
//! (`Settings.import_profile/2`).

use std::sync::LazyLock;
use std::time::Duration;

use mydia_net::{Client, RawRequest};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::error::QualityError;
use crate::service::{ProfileOrigin, QualityProfileInput, QualityProfileView, QualityService};
use crate::standards::QualityStandards;

const IMPORT_TIMEOUT: Duration = Duration::from_secs(30);
/// A profile is a few hundred bytes; anything past this is not one.
const IMPORT_MAX_BYTES: usize = 1024 * 1024;

/// The upgrade score each retired `upgrade_until_quality` resolution means.
const LEGACY_UPGRADE_SCORES: &[(&str, i32)] = &[
    ("480p", 40),
    ("576p", 45),
    ("720p", 60),
    ("1080p", 85),
    ("2160p", 95),
];
const LEGACY_UPGRADE_DEFAULT_SCORE: i32 = 85;

/// Where a preset comes from, and the filter it is listed under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PresetCategory {
    TrashGuides,
    Profilarr,
    StorageOptimized,
    UseCase,
}

/// A curated quality profile an operator can import.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct QualityPreset {
    pub id: String,
    pub name: String,
    pub category: PresetCategory,
    pub description: String,
    pub tags: Vec<String>,
    pub source: String,
    pub source_url: Option<String>,
    pub profile_data: PresetProfile,
}

/// The profile a preset creates.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PresetProfile {
    pub name: String,
    pub description: Option<String>,
    pub upgrades_allowed: Option<bool>,
    pub upgrade_until_score: Option<i32>,
    pub quality_standards: QualityStandards,
}

#[expect(
    clippy::expect_used,
    reason = "the file is compiled in and a test imports every preset"
)]
static PRESETS: LazyLock<Vec<QualityPreset>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("presets.json")).expect("presets.json is valid")
});

/// `QualityProfilePresets.list_presets/0`.
pub fn quality_presets() -> &'static [QualityPreset] {
    &PRESETS
}

impl QualityService {
    /// Creates the profile of a curated preset.
    pub async fn import_preset(&self, id: &str) -> Result<QualityProfileView, QualityError> {
        let preset = quality_presets()
            .iter()
            .find(|preset| preset.id == id)
            .ok_or(QualityError::PresetNotFound)?;
        let data = preset.profile_data.clone();
        self.create_profile(QualityProfileInput {
            name: data.name,
            description: data.description,
            upgrades_allowed: data.upgrades_allowed,
            upgrade_until_score: data.upgrade_until_score,
            min_upgrade_margin: None,
            grab_delay_hours: None,
            quality_standards: data.quality_standards,
        })
        .await
    }

    /// `Settings.import_profile/2` for a URL: creates the exported profile
    /// (JSON or YAML, `schema_version` 1) the URL serves.
    pub async fn import_profile_url(&self, url: &str) -> Result<QualityProfileView, QualityError> {
        let url = url.trim();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Err(QualityError::invalid("", "Invalid source: must be a URL"));
        }
        let content = self.fetch_profile(url).await?;
        let (input, version) = parse_profile(&content)?;
        if self.get_profile_by_name(&input.name).await?.is_some() {
            return Err(QualityError::Conflict(format!(
                "Profile '{}' already exists.",
                input.name
            )));
        }
        self.insert_profile(
            input,
            ProfileOrigin {
                version,
                source_url: Some(url.to_owned()),
                synced: true,
            },
        )
        .await
    }

    async fn fetch_profile(&self, url: &str) -> Result<String, QualityError> {
        let fail = |reason: String| {
            QualityError::invalid("", format!("Failed to fetch from URL: {reason}"))
        };
        let mut request = RawRequest::get(url, IMPORT_TIMEOUT);
        request.max_bytes = Some(IMPORT_MAX_BYTES);
        let reply = Client::new(&self.current_config())
            .raw(request)
            .await
            .map_err(|error| fail(error.to_string()))?;
        if reply.status != 200 {
            return Err(fail(format!("HTTP {}", reply.status)));
        }
        Ok(String::from_utf8_lossy(&reply.body).into_owned())
    }
}

/// Reads an exported profile and its version (`parse_import_content/1`,
/// `validate_import_schema/1` and `prepare_import_attrs/3`).
fn parse_profile(content: &str) -> Result<(QualityProfileInput, i32), QualityError> {
    let data: Value = match serde_json::from_str(content) {
        Ok(data) => data,
        Err(_) => serde_yaml::from_str(content).map_err(|error| {
            QualityError::invalid(
                "",
                format!("Failed to parse content as JSON or YAML: {error}"),
            )
        })?,
    };
    match data.get("schema_version") {
        Some(version) if version.as_i64() == Some(1) => {}
        Some(version) => {
            return Err(QualityError::invalid(
                "",
                format!(
                    "Unsupported schema version: {version}. This version only supports schema \
                     version 1. Please export the profile from a compatible version."
                ),
            ));
        }
        None => {
            return Err(QualityError::invalid(
                "",
                "Invalid profile format: missing schema_version field. This may be a legacy \
                 format that is no longer supported. Please export the profile from a newer \
                 version.",
            ));
        }
    }
    let missing: Vec<&str> = ["name", "quality_standards"]
        .into_iter()
        .filter(|field| data.get(field).is_none())
        .collect();
    if !missing.is_empty() {
        return Err(QualityError::invalid(
            "",
            format!("Missing required fields: {}", missing.join(", ")),
        ));
    }
    let quality_standards = match &data["quality_standards"] {
        Value::Null => QualityStandards::default(),
        standards => serde_json::from_value(standards.clone())
            .map_err(|error| QualityError::invalid("quality_standards", error.to_string()))?,
    };
    let input = QualityProfileInput {
        name: data["name"].as_str().unwrap_or_default().to_owned(),
        description: data["description"].as_str().map(str::to_owned),
        upgrades_allowed: data["upgrades_allowed"].as_bool(),
        upgrade_until_score: integer(&data, "upgrade_until_score").or_else(|| legacy_score(&data)),
        min_upgrade_margin: integer(&data, "min_upgrade_margin"),
        grab_delay_hours: integer(&data, "grab_delay_hours"),
        quality_standards,
    };
    Ok((input, integer(&data, "version").unwrap_or(1)))
}

/// An integer field; a missing or mistyped one falls back to the default a
/// new profile gets (`resolve_typed/4`).
fn integer(data: &Value, key: &str) -> Option<i32> {
    let value = data.get(key)?;
    let number = value.as_i64().and_then(|n| i32::try_from(n).ok());
    if number.is_none() && !value.is_null() {
        tracing::warn!(key, %value, "Ignoring a value of the wrong type in a quality profile");
    }
    number
}

/// COMPAT: profiles exported before `upgrade_until_score` existed carry a
/// resolution in `upgrade_until_quality` instead.
fn legacy_score(data: &Value) -> Option<i32> {
    let quality = data["upgrade_until_quality"].as_str()?;
    Some(
        LEGACY_UPGRADE_SCORES
            .iter()
            .find(|(name, _)| *name == quality)
            .map_or(LEGACY_UPGRADE_DEFAULT_SCORE, |(_, score)| *score),
    )
}
