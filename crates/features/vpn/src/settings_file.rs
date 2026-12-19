//! Renders and writes `settings.env`, the file the root-side gluetun loop
//! reads (`Mydia.Vpn.SettingsFile`).
//!
//! One `KEY=value` per line, no quoting, no shell evaluation. Keys are written
//! in the loop's allowlist order, `VPN_ENABLED` first and `TUNNEL_TORRENTS`
//! (`1` or `0`, from `built_in_torrent.through_vpn`) last, with `CONTROL_PORT`,
//! `PROXY_PORT` and `API_PORT` just before it. Fields whose environment
//! variable is set are left out: those values reach gluetun from the root's
//! own environment and are never copied to disk. Nil and blank fields are
//! left out too. The file is written atomically (temp file, then rename) with
//! mode 600 in a mode 700 directory, and not at all when it already holds the
//! same bytes.

use std::collections::HashMap;
use std::fmt;
use std::hash::BuildHasher;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest as _, Sha256};

use crate::config::{SETTINGS_FILE_FIELDS, VpnConfig, VpnField};

/// The settings file lives in a subdirectory of its own: the root-side loop
/// never opens anything under `/config` itself; it reads this file as mydia.
const FILE_NAME: &str = "settings/settings.env";
/// The root-side loop hashes only this much of the file, so a longer file
/// could never match the hash the VPN gate waits for.
pub const MAX_BYTES: usize = 65_536;

/// Why rendering the settings file failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderError {
    LineBreak(&'static str),
    TooLarge(usize),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LineBreak(key) => write!(f, "VPN setting {key} contains a line break"),
            Self::TooLarge(bytes) => write!(
                f,
                "VPN settings are {bytes} bytes, over the {MAX_BYTES} the VPN service reads"
            ),
        }
    }
}

impl std::error::Error for RenderError {}

/// Why writing the settings file failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsWriteError {
    Render(RenderError),
    Write { posix: String },
}

impl fmt::Display for SettingsWriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Render(error) => write!(f, "{error}"),
            Self::Write { posix } => write!(
                f,
                "Could not write the VPN settings file ({posix}). The VPN keeps its previous settings."
            ),
        }
    }
}

impl std::error::Error for SettingsWriteError {}

/// Where the settings file lives (`path/1`).
pub fn path(config: &VpnConfig) -> PathBuf {
    config.gluetun_dir.join(FILE_NAME)
}

/// Lowercase SHA-256 hex of the file content (`hash/1`).
pub fn hash(content: &str) -> String {
    let digest = Sha256::digest(content.as_bytes());
    digest
        .iter()
        .fold(String::with_capacity(64), |mut out, byte| {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
            out
        })
}

/// The file content for this config (`render/2`). `env` is the process
/// environment snapshot, used only to tell which fields come from env.
pub fn render<S: BuildHasher>(
    config: &VpnConfig,
    env: &HashMap<String, String, S>,
) -> Result<String, RenderError> {
    if !config.enabled {
        return Ok("VPN_ENABLED=false\n".to_owned());
    }
    let mut out = String::from("VPN_ENABLED=true\n");
    for &field in SETTINGS_FILE_FIELDS {
        if env_set(env, field.env_var()) {
            continue;
        }
        let Some(value) = config.section.settings_file_value(field) else {
            continue;
        };
        if value.contains(['\n', '\r']) {
            return Err(RenderError::LineBreak(field.gluetun_key()));
        }
        out.push_str(field.gluetun_key());
        out.push('=');
        out.push_str(&value);
        out.push('\n');
    }
    if !env_set(env, VpnField::ControlPort.env_var()) {
        out.push_str("CONTROL_PORT=");
        out.push_str(&config.control_port.to_string());
        out.push('\n');
    }
    if !env_set(env, VpnField::ProxyPort.env_var()) {
        out.push_str("PROXY_PORT=");
        out.push_str(&config.proxy_port.to_string());
        out.push('\n');
    }
    // The loop does not read MYDIA_TORRENT_API_PORT, so this is always written.
    out.push_str("API_PORT=");
    out.push_str(&config.api_port.to_string());
    out.push('\n');
    out.push_str(if config.tunnel_torrents {
        "TUNNEL_TORRENTS=1\n"
    } else {
        "TUNNEL_TORRENTS=0\n"
    });
    if out.len() > MAX_BYTES {
        return Err(RenderError::TooLarge(out.len()));
    }
    Ok(out)
}

/// Writes the file for this config and returns the content hash; skips the
/// write when the file already holds identical bytes (`write/2`).
pub fn write<S: BuildHasher>(
    config: &VpnConfig,
    env: &HashMap<String, String, S>,
) -> Result<String, SettingsWriteError> {
    let content = render(config, env).map_err(SettingsWriteError::Render)?;
    let target = path(config);
    private_dir(target.parent().unwrap_or_else(|| Path::new("."))).map_err(|error| {
        SettingsWriteError::Write {
            posix: format_io_error(&error),
        }
    })?;
    let unchanged = std::fs::read_to_string(&target).is_ok_and(|existing| existing == content);
    if unchanged {
        return Ok(hash(&content));
    }
    atomic_write(&target, content.as_bytes()).map_err(|error| SettingsWriteError::Write {
        posix: format_io_error(&error),
    })?;
    Ok(hash(&content))
}

fn env_set<S: BuildHasher>(env: &HashMap<String, String, S>, name: &str) -> bool {
    env.get(name).is_some_and(|value| !value.trim().is_empty())
}

fn format_io_error(error: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::NotFound => "no such file or directory".to_owned(),
        ErrorKind::PermissionDenied => "permission denied".to_owned(),
        ErrorKind::AlreadyExists => "file already exists".to_owned(),
        _ => error.to_string(),
    }
}

/// Creates the directory mode 700 whatever the umask or an earlier mode, so
/// no other account can reach the file.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    // SIMPLIFIED(vpn): Windows has no mode bits; the directory keeps the
    // default ACL. A full port sets an owner-only ACL (the VPN itself runs
    // only in the Linux container).
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// The temp file is narrowed to 0600 while still empty, so the secrets are
/// never in a file with the umask's wider mode.
fn atomic_write(target: &Path, content: &[u8]) -> std::io::Result<()> {
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = target.with_file_name(format!(
        "{}.{}-{nonce}.tmp",
        target.file_name().map_or_else(
            || "settings.env".to_owned(),
            |n| n.to_string_lossy().into_owned()
        ),
        std::process::id()
    ));
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        // SIMPLIFIED(vpn): Windows has no mode bits; the file is created with
        // the default ACL. A full port sets an owner-only ACL.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(content)?;
        drop(file);
        std::fs::rename(&tmp, target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use super::*;
    use crate::config::{ConfigOptions, VpnConfig};
    use crate::settings::{DEFAULT_CONTROL_PORT, DEFAULT_PROXY_PORT};
    use mydia_config::{LoadOptions, load};
    use mydia_db::Backend;
    use mydia_db::harness::TestDb;

    const KEY: &str = "a=b$c 'd\"";

    async fn vpn_config(env: &[(&str, &str)], dir: Option<&Path>, enabled: bool) -> VpnConfig {
        let db = TestDb::migrated(Backend::Sqlite).await;
        let mut full_env: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        if enabled {
            full_env
                .entry("MYDIA_VPN_SERVICE_PROVIDER".to_owned())
                .or_insert_with(|| "mullvad".to_owned());
        }
        let opts = LoadOptions {
            config_file: PathBuf::from("/nonexistent.yml"),
            env: full_env,
        };
        let config = load(&opts, db.db()).await.unwrap();
        VpnConfig::from_config(
            &config,
            ConfigOptions {
                gluetun_dir: dir.map(Path::to_owned),
                ..ConfigOptions::default()
            },
        )
    }

    fn mullvad_extra() -> Vec<(&'static str, &'static str)> {
        vec![
            ("MYDIA_VPN_VPN_TYPE", "wireguard"),
            ("MYDIA_VPN_WIREGUARD_PRIVATE_KEY", KEY),
        ]
    }

    #[test]
    fn path_is_under_the_gluetun_dir() {
        let mut cfg = base_config();
        cfg.gluetun_dir = PathBuf::from("/x/y");
        assert_eq!(path(&cfg), PathBuf::from("/x/y/settings/settings.env"));
    }

    fn base_config() -> VpnConfig {
        let section = crate::config::VpnSection {
            enabled: true,
            provider: Some("mullvad".to_owned()),
            r#type: Some("wireguard".to_owned()),
            wireguard_private_key: Some(KEY.to_owned()),
            control_port: DEFAULT_CONTROL_PORT,
            proxy_port: DEFAULT_PROXY_PORT,
            ..crate::config::VpnSection::default()
        };
        VpnConfig {
            enabled: true,
            provider: Some("mullvad".to_owned()),
            r#type: Some("wireguard".to_owned()),
            section,
            interface: "wg0".to_owned(),
            env_vpn_names: Vec::new(),
            gluetun_dir: PathBuf::from("/config/gluetun"),
            tunnel_torrents: true,
            port: 51_413,
            control_port: DEFAULT_CONTROL_PORT,
            proxy_port: DEFAULT_PROXY_PORT,
            api_port: 3_030,
            warnings: Vec::new(),
        }
    }

    #[test]
    fn render_writes_allowlisted_keys_and_handles_env_blank_and_off() {
        let cfg = base_config();
        let env = HashMap::new();
        assert_eq!(
            render(&cfg, &env).unwrap(),
            format!(
                "VPN_ENABLED=true\nVPN_SERVICE_PROVIDER=mullvad\nVPN_TYPE=wireguard\nWIREGUARD_PRIVATE_KEY={KEY}\nCONTROL_PORT=47800\nPROXY_PORT=47801\nAPI_PORT=3030\nTUNNEL_TORRENTS=1\n"
            )
        );

        let mut off = cfg.clone();
        off.enabled = false;
        assert_eq!(render(&off, &env).unwrap(), "VPN_ENABLED=false\n");

        let mut ports = HashMap::new();
        ports.insert("MYDIA_VPN_CONTROL_PORT".to_owned(), "50000".to_owned());
        ports.insert("MYDIA_VPN_PROXY_PORT".to_owned(), "50001".to_owned());
        let out = render(&cfg, &ports).unwrap();
        assert!(!out.contains("CONTROL_PORT"));
        assert!(!out.contains("PROXY_PORT"));
        assert!(out.contains("API_PORT=3030\n"));

        let mut key_env = HashMap::new();
        key_env.insert("MYDIA_VPN_WIREGUARD_PRIVATE_KEY".to_owned(), "x".to_owned());
        assert!(
            !render(&cfg, &key_env)
                .unwrap()
                .contains("WIREGUARD_PRIVATE_KEY")
        );
        key_env.insert(
            "MYDIA_VPN_WIREGUARD_PRIVATE_KEY".to_owned(),
            "  ".to_owned(),
        );
        assert!(
            render(&cfg, &key_env)
                .unwrap()
                .contains("WIREGUARD_PRIVATE_KEY=")
        );

        let mut pf = cfg.clone();
        pf.section.port_forwarding = true;
        assert!(
            render(&pf, &env)
                .unwrap()
                .contains("VPN_PORT_FORWARDING=on\n")
        );
        pf.section.port_forwarding = false;
        assert!(!render(&pf, &env).unwrap().contains("VPN_PORT_FORWARDING"));

        let mut notunnel = cfg.clone();
        notunnel.tunnel_torrents = false;
        assert!(
            render(&notunnel, &env)
                .unwrap()
                .contains("TUNNEL_TORRENTS=0\n")
        );
    }

    #[test]
    fn render_orders_values_and_rejects_newlines_and_oversize() {
        let mut cfg = base_config();
        cfg.section.provider = Some("protonvpn".to_owned());
        cfg.section.r#type = Some("openvpn".to_owned());
        cfg.section.wireguard_private_key = None;
        cfg.section.openvpn_user = Some("u".to_owned());
        cfg.section.openvpn_password = Some("p".to_owned());
        cfg.section.wireguard_addresses = Some(String::new());
        cfg.section.server_countries = Some("Sweden".to_owned());
        cfg.section.server_regions = None;
        cfg.section.server_cities = Some("Oslo".to_owned());
        cfg.section.server_hostnames = Some("h1".to_owned());
        let out = render(&cfg, &HashMap::new()).unwrap();
        assert_eq!(
            out,
            "VPN_ENABLED=true\nVPN_SERVICE_PROVIDER=protonvpn\nVPN_TYPE=openvpn\nOPENVPN_USER=u\nOPENVPN_PASSWORD=p\nSERVER_COUNTRIES=Sweden\nSERVER_CITIES=Oslo\nSERVER_HOSTNAMES=h1\nCONTROL_PORT=47800\nPROXY_PORT=47801\nAPI_PORT=3030\nTUNNEL_TORRENTS=1\n"
        );

        cfg.section.openvpn_password = Some("sekrit\nINJECT=1".to_owned());
        let error = render(&cfg, &HashMap::new()).unwrap_err();
        assert_eq!(error, RenderError::LineBreak("OPENVPN_PASSWORD"));
        assert!(!error.to_string().contains("sekrit"));

        let long = "k".repeat(10_000);
        let mut huge = base_config();
        huge.section.wireguard_private_key = Some(long.clone());
        huge.section.wireguard_addresses = Some(long.clone());
        huge.section.openvpn_user = Some(long.clone());
        huge.section.openvpn_password = Some(long.clone());
        huge.section.server_countries = Some(long.clone());
        huge.section.server_regions = Some(long.clone());
        huge.section.server_cities = Some(long.clone());
        huge.section.server_hostnames = Some(long);
        let error = render(&huge, &HashMap::new()).unwrap_err();
        assert!(error.to_string().contains("65536"));
        assert!(!error.to_string().contains("kkkk"));
    }

    #[test]
    fn hash_is_lowercase_sha256_hex() {
        assert_eq!(
            hash("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn write_is_private_atomic_and_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = base_config();
        cfg.gluetun_dir = dir.path().join("gluetun");
        let content = render(&cfg, &HashMap::new()).unwrap();
        let written = write(&cfg, &HashMap::new()).unwrap();
        assert_eq!(written, hash(&content));
        let target = path(&cfg);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), content);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&target), 0o600);
            assert_eq!(mode(target.parent().unwrap()), 0o700);
        }
        let entries: Vec<_> = std::fs::read_dir(target.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, ["settings.env"]);

        // An identical second write leaves the file untouched.
        std::fs::write(&target, &content).unwrap();
        assert_eq!(write(&cfg, &HashMap::new()).unwrap(), written);
        let mut other = cfg.clone();
        other.section.server_cities = Some("Oslo".to_owned());
        assert_ne!(write(&other, &HashMap::new()).unwrap(), written);

        // The settings directory is kept private when it already exists wider.
        let wide_dir = dir.path().join("wide/settings");
        std::fs::create_dir_all(&wide_dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&wide_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut wide = base_config();
        wide.gluetun_dir = dir.path().join("wide");
        write(&wide, &HashMap::new()).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&wide_dir).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
    }

    #[tokio::test]
    async fn from_config_render_includes_built_torrent_values() {
        let mut env = mullvad_extra();
        env.push(("MYDIA_TORRENT_API_PORT", "4000"));
        env.push(("MYDIA_TORRENT_THROUGH_VPN", "false"));
        let cfg = vpn_config(&env, None, true).await;
        let out = render(&cfg, &HashMap::new()).unwrap();
        assert!(out.contains("API_PORT=4000\n"), "{out}");
        assert!(out.contains("TUNNEL_TORRENTS=0\n"), "{out}");
    }
}
