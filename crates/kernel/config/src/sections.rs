//! Config sections owned by the kernel.

use std::hash::BuildHasher;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use serde::{Deserialize, Serialize};

/// The schemes Elixir's server schema accepts (`validate_inclusion(:url_scheme,
/// ["http", "https"])`), in the schema's order.
pub const URL_SCHEMES: &[&str] = &["http", "https"];

/// Whether `scheme` is exactly one of [`URL_SCHEMES`] (no trimming or case
/// folding, as Elixir's inclusion check).
pub fn is_url_scheme(scheme: &str) -> bool {
    URL_SCHEMES.contains(&scheme)
}

/// One top-level section of the configuration (`server`, `database`, ...).
pub trait Section: serde::de::DeserializeOwned + Serialize + Default {
    /// The YAML key, and the prefix of dotted overlay keys.
    const KEY: &'static str;
    /// `(ENV_VAR, "dotted.key")` pairs. When several variables map to the same
    /// key, the one listed first wins.
    const ENV: &'static [(&'static str, &'static str)];
    /// Dotted keys fixed at boot, before the database is read: their
    /// `config_settings` rows never apply, and a reload keeps their YAML value.
    const BOOT_KEYS: &'static [&'static str] = &[];

    /// A value with every field populated, whose field types guide parsing
    /// raw strings from the environment and the overlay (`"12"` becomes a
    /// number where the template holds one). Defaults to [`Default`]; a
    /// section whose default leaves a numeric or boolean `Option` empty
    /// overrides it.
    fn type_template() -> Self {
        Self::default()
    }

    /// Checks a raw environment or overlay value for the dotted field `key`
    /// (relative to the section) beyond the type [`type_template`](Self::type_template)
    /// implies, such as inclusion in a fixed set. Returns the expectation,
    /// without the value. Defaults to accepting everything.
    fn validate_field(_key: &str, _raw: &str) -> Result<(), String> {
        Ok(())
    }

    /// Checks the section after all layers are merged, including a YAML file
    /// where a raw value bypasses [`validate_field`](Self::validate_field).
    fn validate(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The bind address from `LISTEN_ADDRESS`, else its deprecated name `PHX_IP`
/// (`config/runtime.exs`): absent means `0.0.0.0`, `::` is the IPv6 wildcard
/// and any other value is a dotted IPv4 address (Elixir splits on `.` and
/// parses each part as an integer).
pub fn listen_ip<S: BuildHasher>(
    env: &std::collections::HashMap<String, String, S>,
) -> Result<IpAddr, String> {
    let set = |name: &'static str| env.get(name).map(|value| (name, value.as_str()));
    let (name, value) = set("LISTEN_ADDRESS")
        .filter(|(_, value)| !value.is_empty())
        .or_else(|| set("PHX_IP"))
        .unzip();
    match value {
        None | Some("0.0.0.0") => Ok(IpAddr::V4(Ipv4Addr::UNSPECIFIED)),
        Some("::") => Ok(IpAddr::V6(Ipv6Addr::UNSPECIFIED)),
        Some(other) => parse_dotted_ipv4(other).ok_or_else(|| {
            format!(
                "{} must be \"::\", \"0.0.0.0\" or a dotted IPv4 address, got: {other:?}",
                name.unwrap_or("LISTEN_ADDRESS")
            )
        }),
    }
}

/// Variables that kept the Elixir server's names, each with the name that
/// replaced it. The ones that only lost a prefix are in `env_names`. The old names are deprecated, but they are read as before and
/// there is no plan to remove them. The new name wins when both are set.
const DEPRECATED_ENV: &[(&str, &str)] = &[
    ("SECRET_KEY_BASE", "SECRET_KEY"),
    ("GUARDIAN_SECRET_KEY", "JWT_SECRET_KEY"),
    ("PHX_HOST", "URL_HOST"),
    ("PHX_IP", "LISTEN_ADDRESS"),
    ("OBAN_POLL_INTERVAL", "JOBS_POLL_INTERVAL"),
    ("OBAN_MAX_AGE_DAYS", "JOBS_MAX_AGE_DAYS"),
    ("MYDIA_DEBUG", "LOG_LEVEL"),
];

/// The deprecated variables that supply a value, each with the name that
/// replaced it: the old one is set and the new one is not.
pub fn deprecated_env_in_use<S: BuildHasher>(
    env: &std::collections::HashMap<String, String, S>,
) -> Vec<(&'static str, &'static str)> {
    // Each pair counts a value as set when its reader does: the logging setup
    // trims, the section loader takes any value that is not empty.
    let set = |name: &str, trims: bool| {
        env.get(name)
            .is_some_and(|value| !(if trims { value.trim() } else { value }).is_empty())
    };
    DEPRECATED_ENV
        .iter()
        .copied()
        .filter(|&(old, new)| {
            let trims = new == "LOG_LEVEL";
            set(old, trims) && !set(new, trims)
        })
        .collect()
}

fn parse_dotted_ipv4(value: &str) -> Option<IpAddr> {
    let parts: Vec<&str> = value.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut octets = [0u8; 4];
    for (slot, part) in octets.iter_mut().zip(parts) {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse::<u8>().ok()?;
    }
    Some(IpAddr::V4(Ipv4Addr::from(octets)))
}

/// HTTP server settings. Defaults and variables match Elixir's `Mydia.Config.Schema.Server`,
/// without its `host`, which nothing reads: the listen address is [`listen_ip`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub port: u16,
    pub url_scheme: String,
    pub url_host: String,
    pub secret_key_base: Option<String>,
    pub guardian_secret_key: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            port: 4000,
            url_scheme: "http".to_owned(),
            url_host: "localhost".to_owned(),
            secret_key_base: None,
            guardian_secret_key: None,
        }
    }
}

impl Section for ServerConfig {
    const KEY: &'static str = "server";
    // The first name listed for a key wins, so each deprecated name follows its
    // replacement (`DEPRECATED_ENV`). Elixir's loader has
    // the same order for `URL_HOST` and `PHX_HOST` (`load_server_env`).
    const ENV: &'static [(&'static str, &'static str)] = &[
        ("PORT", "server.port"),
        ("URL_SCHEME", "server.url_scheme"),
        ("URL_HOST", "server.url_host"),
        ("PHX_HOST", "server.url_host"),
        ("SECRET_KEY", "server.secret_key_base"),
        ("SECRET_KEY_BASE", "server.secret_key_base"),
        ("JWT_SECRET_KEY", "server.guardian_secret_key"),
        ("GUARDIAN_SECRET_KEY", "server.guardian_secret_key"),
    ];
    // The listener binds the bootstrap port. A stored one would only put a
    // port nothing listens on into the links built from this section.
    const BOOT_KEYS: &'static [&'static str] = &["server.port"];

    fn validate_field(key: &str, raw: &str) -> Result<(), String> {
        if key == "url_scheme" && !is_url_scheme(raw) {
            return Err("one of: http, https".to_owned());
        }
        Ok(())
    }

    fn validate(&self) -> Result<(), String> {
        if !is_url_scheme(&self.url_scheme) {
            return Err("`server.url_scheme` must be one of: http, https".to_owned());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn listen_ip_reads_phx_ip_like_runtime_exs() {
        let env = |value: Option<&str>| {
            let mut map = HashMap::new();
            if let Some(value) = value {
                map.insert("PHX_IP".to_owned(), value.to_owned());
            }
            map
        };
        assert_eq!(listen_ip(&env(None)), Ok(IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
        assert_eq!(
            listen_ip(&env(Some("0.0.0.0"))),
            Ok(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
        );
        assert_eq!(
            listen_ip(&env(Some("::"))),
            Ok(IpAddr::V6(Ipv6Addr::UNSPECIFIED))
        );
        assert_eq!(
            listen_ip(&env(Some("127.0.0.1"))),
            Ok(IpAddr::V4(Ipv4Addr::LOCALHOST))
        );
        assert_eq!(
            listen_ip(&env(Some("192.168.1.10"))),
            Ok(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10)))
        );
        for bad in [
            "",
            "::1",
            "localhost",
            "1.2.3",
            "1.2.3.4.5",
            "1.2.3.256",
            "1.2.3.x",
        ] {
            assert!(listen_ip(&env(Some(bad))).is_err(), "{bad}");
        }
        // HOST does not affect the bind address.
        let mut host_only = HashMap::new();
        host_only.insert("HOST".to_owned(), "127.0.0.1".to_owned());
        assert_eq!(listen_ip(&host_only), Ok(IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
    }

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn listen_address_wins_over_phx_ip() {
        let localhost = Ok(IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(
            listen_ip(&env(&[("LISTEN_ADDRESS", "127.0.0.1")])),
            localhost
        );
        assert_eq!(
            listen_ip(&env(&[("LISTEN_ADDRESS", "127.0.0.1"), ("PHX_IP", "::")])),
            localhost
        );
        assert_eq!(
            listen_ip(&env(&[("LISTEN_ADDRESS", ""), ("PHX_IP", "127.0.0.1")])),
            localhost
        );
        assert_eq!(
            listen_ip(&env(&[("LISTEN_ADDRESS", "")])),
            Ok(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
        );
        // The message names the variable that holds the bad value.
        for name in ["LISTEN_ADDRESS", "PHX_IP"] {
            let message = listen_ip(&env(&[(name, "localhost")])).unwrap_err();
            assert!(message.starts_with(&format!("{name} must be")), "{message}");
        }
    }

    #[test]
    fn deprecated_names_are_reported_only_while_they_supply_the_value() {
        assert!(deprecated_env_in_use(&env(&[("SECRET_KEY", "a"), ("PHX_IP", "")])).is_empty());
        assert_eq!(
            deprecated_env_in_use(&env(&[
                ("SECRET_KEY_BASE", "a"),
                ("PHX_IP", "::"),
                ("LISTEN_ADDRESS", "::"),
                ("PHX_HOST", "mydia.example"),
                ("URL_HOST", ""),
            ])),
            [("SECRET_KEY_BASE", "SECRET_KEY"), ("PHX_HOST", "URL_HOST")]
        );
        // Spaces alone are a value to the section loader, but not to the
        // logging setup.
        assert!(
            deprecated_env_in_use(&env(&[("URL_HOST", " "), ("PHX_HOST", "mydia.example")]))
                .is_empty()
        );
        assert_eq!(
            deprecated_env_in_use(&env(&[("LOG_LEVEL", " "), ("MYDIA_DEBUG", "true")])),
            [("MYDIA_DEBUG", "LOG_LEVEL")]
        );
    }
}
