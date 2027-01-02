//! The built-in torrent client's settings, built from the layered
//! `built_in_torrent` section (`Mydia.Downloads.BuiltIn.Config`, with
//! `Mydia.Config.Env.BuiltInTorrentEnv`'s and
//! `Mydia.Config.Schema.BuiltInTorrent`'s rules in [`Section`]).
//!
//! Pure: callers pass the section, the environment and the other configured
//! clients, so tests never touch global env. The VPN is `mydia_vpn`'s; this
//! config only records whether torrents go through it and on which interface.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use mydia_config::{Config, SettingDef};
use mydia_vpn::VpnConfig;
use serde_json::Value;

use super::status::{SetVariable, Warning};
use crate::settings::{
    BUILT_IN_API_PORT, BUILT_IN_DOWNLOAD_LIMIT_KIB, BUILT_IN_DOWNLOAD_PATH, BUILT_IN_ENABLED,
    BUILT_IN_LISTEN_PORT, BUILT_IN_MIN_FREE_SPACE_GB, BUILT_IN_PRIORITY, BUILT_IN_SEED_GOAL_ACTION,
    BUILT_IN_SEED_RATIO, BUILT_IN_SEED_TIME, BUILT_IN_STATE_PATH, BUILT_IN_THROUGH_VPN,
    BUILT_IN_UPLOAD_LIMIT_KIB,
};

/// Written to the state directory once the client is on, so a later boot
/// keeps it on after the user adds clients of their own.
const MARKER: &str = "enabled";
/// A tunneled rqbit runs in the VPN's namespace without capabilities, and
/// that namespace keeps the kernel's unprivileged port floor.
const FIRST_UNPRIVILEGED_PORT: u16 = 1024;
/// rqbit's limiter burst equals the limit and it errors on a 16 KiB block
/// larger than the burst, so a lower limit never transfers.
pub const MIN_RATE_LIMIT_KIB: i64 = 16;
/// rqbit takes the limits in bytes per second as a `u32`.
pub const MAX_RATE_LIMIT_KIB: i64 = 4_294_967_295 / 1024;
/// `min_free_space_gb` is decimal gigabytes.
const GB: u64 = 1_000_000_000;

/// In the media volume, so imports can hardlink. Elixir and 1.0.0 used
/// `/data/downloads`; rqbit keeps each existing torrent's own folder.
const DEFAULT_DOWNLOAD_PATH: &str = "/media/downloads";
/// The default until 1.0.0. An install that has the folder keeps it: its
/// `/media` may not be a volume, or not one Mydia can write to.
const FORMER_DOWNLOAD_PATH: &str = "/data/downloads";
const DEFAULT_STATE_DIR: &str = "/config/rqbit";
const DEFAULT_PORT: u16 = 51_413;
const DEFAULT_API_PORT: u16 = 3_030;
const DEFAULT_MIN_FREE_SPACE_GB: i64 = 5;
const DEFAULT_PRIORITY: i32 = 10;

const SECRET_NAMES: &[&str] = &["SECRET_KEY_BASE", "DATABASE_URL", "GUARDIAN_SECRET_KEY"];
const SECRET_FRAGMENTS: &[&str] = &["SECRET", "PASSWORD", "TOKEN"];

/// What happens once a seeding target is reached (`seed_goal_action`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SeedGoalAction {
    #[default]
    Pause,
    Remove,
}

/// The effective `built_in_torrent` values (`Schema.BuiltInTorrent`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Section {
    /// `None` is the automatic rule.
    pub enabled: Option<bool>,
    pub download_path: Option<String>,
    pub state_path: Option<String>,
    pub listen_port: Option<u16>,
    pub api_port: Option<u16>,
    pub min_free_space_gb: Option<i64>,
    pub priority: Option<i32>,
    pub download_limit_kib: Option<i64>,
    pub upload_limit_kib: Option<i64>,
    pub through_vpn: Option<bool>,
    pub seed_ratio: Option<f64>,
    pub seed_time: Option<i64>,
    pub seed_goal_action: Option<SeedGoalAction>,
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.trim().to_owned()).filter(|text| !text.is_empty()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

pub(crate) fn parse_int(raw: &str, min: i64, max: i64) -> Option<i64> {
    raw.trim()
        .parse::<i64>()
        .ok()
        .filter(|value| (min..=max).contains(value))
}

pub(crate) fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

pub(crate) fn parse_ratio(raw: &str) -> Option<f64> {
    raw.trim()
        .parse::<f64>()
        .ok()
        .filter(|ratio| ratio.is_finite() && *ratio >= 0.0)
}

pub(crate) fn parse_action(raw: &str) -> Option<SeedGoalAction> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "pause" => Some(SeedGoalAction::Pause),
        "remove" => Some(SeedGoalAction::Remove),
        _ => None,
    }
}

fn parse_port(raw: &str) -> Option<u16> {
    parse_int(raw, 1, 65_535).and_then(|port| u16::try_from(port).ok())
}

/// Where downloads go when no layer says: `former` while it exists.
fn default_download_path(former: &Path) -> String {
    if former.is_dir() {
        former.to_string_lossy().into_owned()
    } else {
        DEFAULT_DOWNLOAD_PATH.to_owned()
    }
}

/// The raw values of the `built_in_torrent` layers. An unusable value in one
/// layer falls through to the next, as `BuiltInTorrentEnv` leaves such a
/// variable out and Elixir skips a stored row that does not cast.
struct Layers<'a> {
    config: &'a Config,
    rows: BTreeMap<String, String>,
    yaml: Option<Value>,
}

impl Layers<'_> {
    fn read<T>(&self, def: &SettingDef, parse: impl Fn(&str) -> Option<T>) -> Option<T> {
        self.read_set(def, &parse)
            .or_else(|| def.default.and_then(&parse))
    }

    /// [`read`](Self::read) without the default.
    fn read_set<T>(&self, def: &SettingDef, parse: impl Fn(&str) -> Option<T>) -> Option<T> {
        let env = def
            .env
            .iter()
            .filter_map(|name| self.config.env_value(name))
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
            .find_map(&parse);
        env.or_else(|| {
            self.rows
                .get(def.key)
                .map(|raw| raw.trim())
                .filter(|raw| !raw.is_empty())
                .and_then(&parse)
        })
        .or_else(|| {
            let field = def.key.rsplit('.').next()?;
            let raw = text(self.yaml.as_ref()?.get(field)?)?;
            parse(&raw)
        })
    }
}

impl Section {
    #[must_use]
    pub fn from_config(config: &Config) -> Self {
        let layers = Layers {
            config,
            rows: config.stored_rows_with_prefix("built_in_torrent."),
            yaml: config.yaml_raw("built_in_torrent"),
        };
        let string = |raw: &str| Some(raw.to_owned());
        let limit = |raw: &str| parse_int(raw, MIN_RATE_LIMIT_KIB, MAX_RATE_LIMIT_KIB);
        Self {
            enabled: layers.read(&BUILT_IN_ENABLED, parse_bool),
            download_path: layers
                .read_set(&BUILT_IN_DOWNLOAD_PATH, string)
                .or_else(|| Some(default_download_path(Path::new(FORMER_DOWNLOAD_PATH)))),
            state_path: layers.read(&BUILT_IN_STATE_PATH, string),
            listen_port: layers.read(&BUILT_IN_LISTEN_PORT, parse_port),
            api_port: layers.read(&BUILT_IN_API_PORT, parse_port),
            min_free_space_gb: layers.read(&BUILT_IN_MIN_FREE_SPACE_GB, |raw| {
                parse_int(raw, 0, i64::MAX)
            }),
            priority: layers
                .read(&BUILT_IN_PRIORITY, |raw| {
                    parse_int(raw, 1, i64::from(i32::MAX))
                })
                .and_then(|priority| i32::try_from(priority).ok()),
            download_limit_kib: layers.read(&BUILT_IN_DOWNLOAD_LIMIT_KIB, limit),
            upload_limit_kib: layers.read(&BUILT_IN_UPLOAD_LIMIT_KIB, limit),
            through_vpn: layers.read(&BUILT_IN_THROUGH_VPN, parse_bool),
            seed_ratio: layers.read(&BUILT_IN_SEED_RATIO, parse_ratio),
            seed_time: layers.read(&BUILT_IN_SEED_TIME, |raw| parse_int(raw, 0, i64::MAX / 60)),
            seed_goal_action: layers.read(&BUILT_IN_SEED_GOAL_ACTION, parse_action),
        }
    }
}

/// The clients configured other than the built-in one
/// (`Manager.summarize_clients/1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherClients {
    /// Every configured client counts, of any type and enabled or not.
    Known {
        count: usize,
        /// One of them holds the reserved name.
        name_taken: bool,
    },
    /// They could not be read, which never counts as a new install.
    Unknown,
}

impl OtherClients {
    pub const NONE: Self = Self::Known {
        count: 0,
        name_taken: false,
    };
}

/// What the wanted rule asks the system (`:find_executable`, `:file_exists?`).
pub trait Probe {
    fn rqbit_on_path(&self) -> bool;
    fn file_exists(&self, path: &Path) -> bool;
}

/// Looks for `rqbit` as the engine would start it, and at the real files.
#[derive(Debug, Clone)]
pub struct SystemProbe {
    pub rqbit_path: String,
}

impl Probe for SystemProbe {
    fn rqbit_on_path(&self) -> bool {
        find_executable(&self.rqbit_path).is_some()
    }

    fn file_exists(&self, path: &Path) -> bool {
        path.is_file()
    }
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

/// `System.find_executable/1`: `name` itself when it is a path, else the
/// first executable of that name on the `PATH`.
#[must_use]
pub fn find_executable(name: &str) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.components().count() > 1 {
        return is_executable(direct).then(|| direct.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        let plain = dir.join(name);
        if is_executable(&plain) {
            return Some(plain);
        }
        if cfg!(windows) {
            let exe = dir.join(format!("{name}.exe"));
            return is_executable(&exe).then_some(exe);
        }
        None
    })
}

/// The built-in client's config (`BuiltIn.Config`).
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltInConfig {
    pub enabled: bool,
    /// The explicit `enabled` value, `None` for the automatic rule.
    pub explicit: Option<bool>,
    /// Automatic, no other client, and only a missing `rqbit` keeps it off.
    pub rqbit_missing: bool,
    pub download_path: String,
    pub state_dir: String,
    pub port: u16,
    pub api_port: u16,
    pub min_free_space_bytes: u64,
    pub priority: i32,
    pub download_limit_bps: Option<u64>,
    pub upload_limit_bps: Option<u64>,
    /// The VPN's interface when torrents go through it.
    pub tunnel: Option<String>,
    pub seed_ratio: Option<f64>,
    /// Minutes.
    pub seed_time: Option<i64>,
    pub seed_goal_action: SeedGoalAction,
    pub warnings: Vec<Warning>,
}

/// What a reload compares to decide whether the engine restarts
/// (`Config.restart_key/1`): the values rqbit or its command depend on. The
/// warnings, seeding fields, priority and disk reserve are read live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestartKey {
    enabled: bool,
    explicit: Option<bool>,
    rqbit_missing: bool,
    download_path: String,
    state_dir: String,
    port: u16,
    api_port: u16,
    download_limit_bps: Option<u64>,
    upload_limit_bps: Option<u64>,
    tunnel: Option<String>,
}

fn wanted(section: &Section, state_dir: &str, others: OtherClients, probe: &dyn Probe) -> bool {
    section.enabled.unwrap_or_else(|| {
        probe.file_exists(&Path::new(state_dir).join(MARKER))
            || (matches!(others, OtherClients::Known { count: 0, .. }) && probe.rqbit_on_path())
    })
}

impl BuiltInConfig {
    /// Decides whether the built-in client runs, and with which settings
    /// (`Config.from_runtime/4`). With `enabled` unset it turns on for a new
    /// install (no other client of any kind, `rqbit` on the `PATH`) and for
    /// one the marker file records. It stays off with a warning while another
    /// client holds its name, or while it would be tunneled on a port below
    /// 1024.
    #[must_use]
    pub fn from_section(
        section: &Section,
        env: &HashMap<String, String>,
        others: OtherClients,
        vpn: Option<&VpnConfig>,
        probe: &dyn Probe,
    ) -> Self {
        let state_dir = section
            .state_path
            .clone()
            .unwrap_or_else(|| DEFAULT_STATE_DIR.to_owned());
        let wanted = wanted(section, &state_dir, others, probe);
        let port = section.listen_port.unwrap_or(DEFAULT_PORT);
        let api_port = section.api_port.unwrap_or(DEFAULT_API_PORT);
        let tunnel = vpn
            .filter(|vpn| vpn.enabled && vpn.tunnel_torrents)
            .map(|vpn| vpn.interface.clone());

        let mut blockers = Vec::new();
        if wanted
            && matches!(
                others,
                OtherClients::Known {
                    name_taken: true,
                    ..
                }
            )
        {
            blockers.push(Warning::ReservedNameTaken);
        }
        if wanted && tunnel.is_some() && port.min(api_port) < FIRST_UNPRIVILEGED_PORT {
            blockers.push(Warning::TunneledLowPort { port, api_port });
        }
        let enabled = wanted && blockers.is_empty();
        let mut warnings = Vec::new();
        warnings.extend(enabled_warning(env));
        warnings.extend(blockers);
        warnings.extend(value_warnings(env));

        Self {
            enabled,
            explicit: section.enabled,
            rqbit_missing: section.enabled.is_none()
                && !wanted
                && matches!(others, OtherClients::Known { count: 0, .. }),
            download_path: section
                .download_path
                .clone()
                .unwrap_or_else(|| DEFAULT_DOWNLOAD_PATH.to_owned()),
            state_dir,
            port,
            api_port,
            min_free_space_bytes: u64::try_from(
                section
                    .min_free_space_gb
                    .unwrap_or(DEFAULT_MIN_FREE_SPACE_GB),
            )
            .unwrap_or(0)
            .saturating_mul(GB),
            priority: section.priority.unwrap_or(DEFAULT_PRIORITY),
            download_limit_bps: kib_to_bps(section.download_limit_kib),
            upload_limit_bps: kib_to_bps(section.upload_limit_kib),
            tunnel,
            seed_ratio: section.seed_ratio,
            seed_time: section.seed_time,
            seed_goal_action: section.seed_goal_action.unwrap_or_default(),
            warnings,
        }
    }

    #[must_use]
    pub fn restart_key(&self) -> RestartKey {
        RestartKey {
            enabled: self.enabled,
            explicit: self.explicit,
            rqbit_missing: self.rqbit_missing,
            download_path: self.download_path.clone(),
            state_dir: self.state_dir.clone(),
            port: self.port,
            api_port: self.api_port,
            download_limit_bps: self.download_limit_bps,
            upload_limit_bps: self.upload_limit_bps,
            tunnel: self.tunnel.clone(),
        }
    }

    /// Where the manager records that this install runs the built-in client.
    #[must_use]
    pub fn marker_path(&self) -> PathBuf {
        Path::new(&self.state_dir).join(MARKER)
    }

    /// The operator's seeding target, or `None` without one. A ratio of 0 is
    /// a target (`BuiltIn.seeding_target/0`).
    #[must_use]
    pub fn seeding_target(&self) -> Option<SeedingTarget> {
        if self.seed_ratio.is_none() && self.seed_time.is_none() {
            return None;
        }
        Some(SeedingTarget {
            ratio: self.seed_ratio,
            seed_time: self.seed_time.map(|minutes| minutes.saturating_mul(60)),
            action: self.seed_goal_action,
        })
    }
}

/// The operator's seeding target; `seed_time` is in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeedingTarget {
    pub ratio: Option<f64>,
    pub seed_time: Option<i64>,
    pub action: SeedGoalAction,
}

fn kib_to_bps(kib: Option<i64>) -> Option<u64> {
    kib.and_then(|kib| u64::try_from(kib).ok())
        .map(|kib| kib * 1024)
}

fn set_variable(env: &HashMap<String, String>, name: &str, value: &str) -> SetVariable {
    SetVariable {
        name: mydia_config::supplied_name(env, name).to_owned(),
        value: value.to_owned(),
    }
}

fn enabled_warning(env: &HashMap<String, String>) -> Option<Warning> {
    let value = env.get("TORRENT_ENABLED")?;
    (!value.trim().is_empty() && parse_bool(value).is_none())
        .then(|| Warning::InvalidEnabled(set_variable(env, "TORRENT_ENABLED", value)))
}

fn value_warnings(env: &HashMap<String, String>) -> Vec<Warning> {
    let check = |name: &str, min: i64, max: i64, warning: fn(SetVariable) -> Warning| {
        let value = env.get(name).filter(|value| !value.trim().is_empty())?;
        parse_int(value, min, max)
            .is_none()
            .then(|| warning(set_variable(env, name, value)))
    };
    let (low, high) = (MIN_RATE_LIMIT_KIB, MAX_RATE_LIMIT_KIB);
    [
        check("TORRENT_PORT", 1, 65_535, Warning::InvalidPort),
        check("TORRENT_API_PORT", 1, 65_535, Warning::InvalidApiPort),
        check(
            "TORRENT_MIN_FREE_SPACE_GB",
            0,
            i64::MAX,
            Warning::InvalidMinFreeSpace,
        ),
        check(
            "TORRENT_PRIORITY",
            1,
            i64::from(i32::MAX),
            Warning::InvalidPriority,
        ),
        check(
            "TORRENT_DOWNLOAD_LIMIT",
            low,
            high,
            Warning::InvalidDownloadLimit,
        ),
        check(
            "TORRENT_UPLOAD_LIMIT",
            low,
            high,
            Warning::InvalidUploadLimit,
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Whether an inherited variable must never reach the engine: the VPN
/// credentials and Mydia's own secrets, matched by name so new ones are
/// covered too (`Config.child_env_unset/1`).
#[must_use]
pub fn secret_name(name: &str) -> bool {
    name.starts_with("VPN_")
        || name.starts_with("MYDIA_VPN_")
        || SECRET_NAMES.contains(&name)
        || name.ends_with("_KEY")
        || SECRET_FRAGMENTS
            .iter()
            .any(|fragment| name.contains(fragment))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;

    #[test]
    fn vpn_credentials_are_secret_under_both_names() {
        for name in ["VPN_OPENVPN_USER", "MYDIA_VPN_OPENVPN_USER"] {
            assert!(secret_name(name), "{name}");
        }
    }

    #[test]
    fn an_existing_former_download_folder_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let former = dir.path().join("downloads");
        assert_eq!(default_download_path(&former), "/media/downloads");
        std::fs::create_dir(&former).unwrap();
        assert_eq!(default_download_path(&former), former.to_str().unwrap());
    }
}
