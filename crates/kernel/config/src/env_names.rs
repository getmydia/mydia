//! Variables that lost their `MYDIA_` prefix.
//!
//! No variable a user sets has the prefix any more. The prefixed names are
//! deprecated, but they keep working and there is no plan to remove them:
//! [`add_current_names`] copies each one to its current name where the process
//! environment is loaded, so the rest of the code knows the current names only.
//!
//! The Docker image, the NixOS module and the systemd units keep writing the
//! prefixed names for the folders they choose. A current name there would beat
//! the prefixed one an existing setup uses to choose another folder.

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::hash::BuildHasher;

const PREFIX: &str = "MYDIA_";

/// Each prefixed name and the one that replaced it. Any other `MYDIA_VPN_*`
/// variable goes to gluetun and only loses the prefix ([`current_name`]).
const PREFIXED_ENV: &[(&str, &str)] = &[
    ("MYDIA_CONFIG_FILE", "CONFIG_FILE"),
    ("MYDIA_DATA_DIR", "DATA_DIR"),
    ("MYDIA_GENERATED_DIR", "GENERATED_DIR"),
    ("MYDIA_METRICS_ENABLED", "METRICS_ENABLED"),
    ("MYDIA_PATH_MAPPING_ROOTS", "PATH_MAPPING_ROOTS"),
    ("MYDIA_PROXY_BYPASS", "PROXY_BYPASS"),
    ("MYDIA_PROXY_INDEXERS", "PROXY_INDEXERS"),
    ("MYDIA_PROXY_METADATA", "PROXY_METADATA"),
    ("MYDIA_PROXY_OTHER", "PROXY_OTHER"),
    ("MYDIA_PROXY_TARGET", "PROXY_TARGET"),
    ("MYDIA_PROXY_URL", "PROXY_URL"),
    ("MYDIA_TAILSCALE_CONTROL_URL", "TAILSCALE_CONTROL_URL"),
    ("MYDIA_TAILSCALE_ENABLED", "TAILSCALE_ENABLED"),
    ("MYDIA_TOOLS_AUTO_PROVISION", "TOOLS_AUTO_PROVISION"),
    ("MYDIA_TORRENT_API_PORT", "TORRENT_API_PORT"),
    ("MYDIA_TORRENT_DOWNLOAD_LIMIT", "TORRENT_DOWNLOAD_LIMIT"),
    ("MYDIA_TORRENT_DOWNLOAD_PATH", "TORRENT_DOWNLOAD_PATH"),
    ("MYDIA_TORRENT_ENABLED", "TORRENT_ENABLED"),
    (
        "MYDIA_TORRENT_MIN_FREE_SPACE_GB",
        "TORRENT_MIN_FREE_SPACE_GB",
    ),
    ("MYDIA_TORRENT_PORT", "TORRENT_PORT"),
    ("MYDIA_TORRENT_PRIORITY", "TORRENT_PRIORITY"),
    ("MYDIA_TORRENT_SEED_GOAL_ACTION", "TORRENT_SEED_GOAL_ACTION"),
    ("MYDIA_TORRENT_SEED_RATIO", "TORRENT_SEED_RATIO"),
    ("MYDIA_TORRENT_SEED_TIME", "TORRENT_SEED_TIME"),
    ("MYDIA_TORRENT_STATE_PATH", "TORRENT_STATE_PATH"),
    ("MYDIA_TORRENT_THROUGH_VPN", "TORRENT_THROUGH_VPN"),
    ("MYDIA_TORRENT_UPLOAD_LIMIT", "TORRENT_UPLOAD_LIMIT"),
    ("MYDIA_TRASH_DIR", "TRASH_DIR"),
    ("MYDIA_VPN_CONTROL_PORT", "VPN_CONTROL_PORT"),
    ("MYDIA_VPN_OPENVPN_PASSWORD", "VPN_OPENVPN_PASSWORD"),
    ("MYDIA_VPN_OPENVPN_USER", "VPN_OPENVPN_USER"),
    ("MYDIA_VPN_PROXY_PORT", "VPN_PROXY_PORT"),
    ("MYDIA_VPN_SERVER_CITIES", "VPN_SERVER_CITIES"),
    ("MYDIA_VPN_SERVER_COUNTRIES", "VPN_SERVER_COUNTRIES"),
    ("MYDIA_VPN_SERVER_HOSTNAMES", "VPN_SERVER_HOSTNAMES"),
    ("MYDIA_VPN_SERVER_REGIONS", "VPN_SERVER_REGIONS"),
    ("MYDIA_VPN_SERVICE_PROVIDER", "VPN_SERVICE_PROVIDER"),
    ("MYDIA_VPN_VPN_INTERFACE", "VPN_INTERFACE"),
    ("MYDIA_VPN_VPN_PORT_FORWARDING", "VPN_PORT_FORWARDING"),
    ("MYDIA_VPN_VPN_TYPE", "VPN_TYPE"),
    ("MYDIA_VPN_WIREGUARD_ADDRESSES", "VPN_WIREGUARD_ADDRESSES"),
    (
        "MYDIA_VPN_WIREGUARD_PRIVATE_KEY",
        "VPN_WIREGUARD_PRIVATE_KEY",
    ),
];

/// Prefixed names the image, the NixOS module and the systemd units set (see
/// the module's documentation). Whoever reads the log may never have set them.
const SET_BY_PACKAGES: &[&str] = &[
    "MYDIA_CONFIG_FILE",
    "MYDIA_DATA_DIR",
    "MYDIA_GENERATED_DIR",
    "MYDIA_TORRENT_DOWNLOAD_PATH",
    "MYDIA_TORRENT_STATE_PATH",
];

/// The name that replaced `name`, and whether [`PREFIXED_ENV`] lists it.
/// `MYDIA_VPN_VPN_X` is `VPN_X`, as gluetun calls it. Variables only Mydia's
/// own packaging, builds and tests use (`MYDIA_SELF_UPDATE`) keep the prefix.
fn current_name(name: &str) -> Option<(&str, bool)> {
    if let Some((_, new)) = PREFIXED_ENV.iter().find(|(old, _)| *old == name) {
        return Some((new, true));
    }
    let bare = name.strip_prefix(PREFIX)?;
    let gluetun = bare.strip_prefix("VPN_")?;
    if gluetun.is_empty() {
        return None;
    }
    let new = if gluetun.starts_with("VPN_") {
        gluetun
    } else {
        bare
    };
    Some((new, false))
}

fn is_set<S: BuildHasher>(env: &HashMap<String, String, S>, name: &str) -> bool {
    env.get(name).is_some_and(|value| !value.trim().is_empty())
}

/// Upper-cases the names this module knows: Windows does not tell `data_dir`
/// from `DATA_DIR`, and has only one of the two.
fn uppercase_known_names<S: BuildHasher>(env: &mut HashMap<String, String, S>) {
    let known = |name: &str| {
        name.starts_with("VPN_")
            || current_name(name).is_some()
            || PREFIXED_ENV.iter().any(|(_, new)| *new == name)
    };
    let renamed: Vec<(String, String)> = env
        .keys()
        .map(|name| (name.clone(), name.to_ascii_uppercase()))
        .filter(|(name, upper)| name != upper && known(upper))
        .collect();
    for (name, upper) in renamed {
        if let Some(value) = env.remove(&name) {
            env.insert(upper, value);
        }
    }
}

/// Gives every prefixed variable its current name too, unless that one is set
/// to something already: the current name wins, and the prefixed one is
/// dropped. So a prefixed name that is left supplies the value, which is how
/// [`prefixed_env_in_use`] finds it. A current name left blank is dropped too.
pub fn add_current_names<S: BuildHasher>(env: &mut HashMap<String, String, S>) {
    if cfg!(windows) {
        uppercase_known_names(env);
    }
    let mut listed = BTreeMap::new();
    let mut passed_on = BTreeMap::new();
    for (name, value) in env.iter().filter(|(_, value)| !value.trim().is_empty()) {
        if let Some((new, is_listed)) = current_name(name) {
            let names = if is_listed {
                &mut listed
            } else {
                &mut passed_on
            };
            names.insert(new.to_owned(), (name.clone(), value.clone()));
        }
    }
    // A listed name first: it was the one read when both were set.
    for (new, (old, value)) in listed.into_iter().chain(passed_on) {
        if is_set(env, &new) {
            env.remove(&old);
        } else {
            env.insert(new, value);
        }
    }
    // A reader that only looks for an empty value would take a blank folder.
    env.retain(|name, value| {
        !value.trim().is_empty() || !PREFIXED_ENV.iter().any(|(_, new)| new == name)
    });
}

/// Whether `old` is where `new`'s value came from. The values differ when a
/// command-line flag replaced it since.
fn supplies<S: BuildHasher>(env: &HashMap<String, String, S>, old: &str, new: &str) -> bool {
    is_set(env, old) && env.get(old) == env.get(new)
}

/// The prefixed variables that supply a value, each with its current name,
/// sorted. Without the ones Mydia's own packages set. `env` has been through
/// [`add_current_names`].
pub fn prefixed_env_in_use<S: BuildHasher>(
    env: &HashMap<String, String, S>,
) -> Vec<(String, String)> {
    let mut in_use: Vec<(String, String)> = env
        .keys()
        .filter(|name| !SET_BY_PACKAGES.contains(&name.as_str()))
        .filter_map(|name| Some((name, current_name(name)?.0)))
        .filter(|(old, new)| supplies(env, old, new))
        .map(|(old, new)| (old.clone(), new.to_owned()))
        .collect();
    in_use.sort_unstable();
    in_use
}

/// The name under which `env` holds `name`'s value: its prefixed name when
/// that is the one set. For telling a user which variable to change.
pub(crate) fn name_in_use<S: BuildHasher>(
    env: &HashMap<String, String, S>,
    name: &'static str,
) -> &'static str {
    PREFIXED_ENV
        .iter()
        .find(|(old, new)| *new == name && supplies(env, old, new))
        .map_or(name, |(old, _)| old)
}

/// [`name_in_use`] for any variable, the ones only gluetun knows included.
pub fn supplied_name<'a, S: BuildHasher>(
    env: &'a HashMap<String, String, S>,
    name: &'a str,
) -> &'a str {
    env.keys()
        .find(|old| {
            current_name(old).is_some_and(|(new, _)| new == name) && supplies(env, old, name)
        })
        .map_or(name, String::as_str)
}

/// `name` from the process environment, else its prefixed name. Blank values
/// count as unset. For the few readers without a [`Config`](crate::Config).
pub(crate) fn process_var(name: &str) -> Option<OsString> {
    let var = |name: &str| {
        std::env::var_os(name).filter(|value| !value.to_string_lossy().trim().is_empty())
    };
    var(name).or_else(|| var(&format!("{PREFIX}{name}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        let mut env = pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        add_current_names(&mut env);
        env
    }

    #[test]
    fn every_prefixed_name_still_works() {
        for (old, new) in PREFIXED_ENV {
            assert_eq!(loaded(&[(old, "x")]).get(*new).unwrap(), "x", "{old}");
            assert!(!new.starts_with(PREFIX), "{new}");
        }
    }

    #[test]
    fn the_current_name_wins_unless_it_is_blank() {
        let both = [("MYDIA_DATA_DIR", "/config"), ("DATA_DIR", "/srv")];
        assert_eq!(loaded(&both)["DATA_DIR"], "/srv");
        let blank = [("MYDIA_DATA_DIR", "/config"), ("DATA_DIR", " ")];
        assert_eq!(loaded(&blank)["DATA_DIR"], "/config");
        assert!(!loaded(&[("MYDIA_DATA_DIR", "")]).contains_key("DATA_DIR"));
        assert!(!loaded(&[("DATA_DIR", " ")]).contains_key("DATA_DIR"));
    }

    #[test]
    fn gluetun_variables_lose_one_prefix() {
        let env = loaded(&[
            ("MYDIA_VPN_VPN_ENDPOINT_IP", "192.0.2.1"),
            ("MYDIA_VPN_SERVER_NAMES", "x"),
            // Read before the rename; the other one never was.
            ("MYDIA_VPN_VPN_TYPE", "wireguard"),
            ("MYDIA_VPN_TYPE", "openvpn"),
        ]);
        assert_eq!(env["VPN_ENDPOINT_IP"], "192.0.2.1");
        assert_eq!(env["VPN_SERVER_NAMES"], "x");
        assert_eq!(env["VPN_TYPE"], "wireguard");
    }

    #[test]
    fn internal_variables_keep_the_prefix() {
        let env = loaded(&[("MYDIA_SELF_UPDATE", "false"), ("MYDIA_VPN_", "x")]);
        assert_eq!(env.len(), 2);
    }

    #[test]
    fn prefixed_names_are_reported_only_while_they_supply_the_value() {
        let env = loaded(&[
            ("MYDIA_TORRENT_PORT", "6881"),
            ("MYDIA_PROXY_URL", "http://old"),
            ("PROXY_URL", "http://new"),
            ("MYDIA_VPN_TZ", "UTC"),
            // The image's.
            ("MYDIA_DATA_DIR", "/config"),
        ]);
        let pair = |old: &str, new: &str| (old.to_owned(), new.to_owned());
        assert_eq!(
            prefixed_env_in_use(&env),
            [
                pair("MYDIA_TORRENT_PORT", "TORRENT_PORT"),
                pair("MYDIA_VPN_TZ", "VPN_TZ")
            ]
        );
        assert_eq!(name_in_use(&env, "TORRENT_PORT"), "MYDIA_TORRENT_PORT");
        assert_eq!(name_in_use(&env, "PROXY_URL"), "PROXY_URL");
        assert_eq!(name_in_use(&env, "PORT"), "PORT");
        assert_eq!(supplied_name(&env, "VPN_TZ"), "MYDIA_VPN_TZ");
        assert_eq!(supplied_name(&env, "PROXY_URL"), "PROXY_URL");
    }

    #[test]
    fn a_prefixed_name_with_the_same_value_is_not_in_use() {
        let env = loaded(&[("MYDIA_TORRENT_PORT", "6881"), ("TORRENT_PORT", "6881")]);
        assert!(prefixed_env_in_use(&env).is_empty());
        assert_eq!(name_in_use(&env, "TORRENT_PORT"), "TORRENT_PORT");
    }

    #[test]
    fn names_windows_holds_in_another_case_are_recognized() {
        let mut env: HashMap<String, String> = [
            ("data_dir", "new"),
            ("mydia_data_dir", "old"),
            ("Path", "kept"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .into();
        uppercase_known_names(&mut env);
        add_current_names(&mut env);
        assert_eq!(env["DATA_DIR"], "new");
        assert_eq!(env["Path"], "kept");
        assert_eq!(env.len(), 2);
    }
}
