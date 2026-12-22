//! The VPN providers the bundled gluetun can use (`Mydia.Vpn.Providers`),
//! built from gluetun v3.41.3: the provider names
//! (`internal/constants/providers/providers.go`'s `All()`, without `custom`
//! and `example`), the providers that accept `VPN_TYPE=wireguard`
//! (`settings/wireguard.go`) and those that accept `VPN_PORT_FORWARDING=on`
//! (`settings/portforward.go`). Every provider accepts `OpenVPN`. Refresh the
//! table when the gluetun version changes.

/// The gluetun release this table was built from.
pub const GLUETUN_VERSION: &str = "v3.41.3";

/// One provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provider {
    /// gluetun's exact `VPN_SERVICE_PROVIDER` string.
    pub name: &'static str,
    /// For display.
    pub label: &'static str,
    /// The `VPN_TYPE`s it accepts, `openvpn` first.
    pub types: &'static [&'static str],
    pub port_forwarding: bool,
}

const OPENVPN: &[&str] = &["openvpn"];
const OPENVPN_WIREGUARD: &[&str] = &["openvpn", "wireguard"];

const fn provider(
    name: &'static str,
    label: &'static str,
    wireguard: bool,
    port_forwarding: bool,
) -> Provider {
    Provider {
        name,
        label,
        types: if wireguard {
            OPENVPN_WIREGUARD
        } else {
            OPENVPN
        },
        port_forwarding,
    }
}

/// Every supported provider, in gluetun's order (`Providers.all/0`).
pub const ALL: &[Provider] = &[
    provider("airvpn", "AirVPN", true, false),
    provider("cyberghost", "CyberGhost", false, false),
    provider("expressvpn", "ExpressVPN", false, false),
    provider("fastestvpn", "FastestVPN", true, false),
    provider("giganews", "Giganews", false, false),
    provider("hidemyass", "HideMyAss", false, false),
    provider("ipvanish", "IPVanish", false, false),
    provider("ivpn", "IVPN", true, false),
    provider("mullvad", "Mullvad", true, false),
    provider("nordvpn", "NordVPN", true, false),
    provider("perfect privacy", "Perfect Privacy", false, true),
    provider("privado", "Privado", false, false),
    provider(
        "private internet access",
        "Private Internet Access",
        false,
        true,
    ),
    provider("privatevpn", "PrivateVPN", false, true),
    provider("protonvpn", "Proton VPN", true, true),
    provider("purevpn", "PureVPN", false, false),
    provider("slickvpn", "SlickVPN", false, false),
    provider("surfshark", "Surfshark", true, false),
    provider("torguard", "TorGuard", false, false),
    provider("vpnsecure", "VPNSecure", false, false),
    provider("vpn unlimited", "VPN Unlimited", false, false),
    provider("vyprvpn", "VyprVPN", false, false),
    provider("windscribe", "Windscribe", true, false),
];

/// The provider gluetun would pick for this `VPN_SERVICE_PROVIDER` value
/// (`Providers.get/1`): case-insensitive, with its one alias, `pia`, standing
/// for `private internet access` (`readVPNServiceProvider`).
#[must_use]
pub fn get(name: &str) -> Option<&'static Provider> {
    let name = name.trim().to_lowercase();
    let name = if name == "pia" {
        "private internet access"
    } else {
        name.as_str()
    };
    ALL.iter().find(|provider| provider.name == name)
}

/// The gluetun variables `provider` needs for `vpn_type` that the form cannot
/// supply (`Providers.extra_env/2`): client certificates and keys, and
/// `AirVPN`'s `WireGuard` preshared key. They go in the container environment
/// as `MYDIA_VPN_<NAME>`.
#[must_use]
pub fn extra_env(provider: &str, vpn_type: &str) -> &'static [&'static str] {
    match (provider, vpn_type) {
        ("airvpn" | "cyberghost" | "vpn unlimited", "openvpn") => &["OPENVPN_CERT", "OPENVPN_KEY"],
        ("airvpn", "wireguard") => &["WIREGUARD_PRESHARED_KEY"],
        ("vpnsecure", "openvpn") => &[
            "OPENVPN_CERT",
            "OPENVPN_ENCRYPTED_KEY",
            "OPENVPN_KEY_PASSPHRASE",
        ],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_like_gluetun_with_the_pia_alias() {
        assert_eq!(get("Mullvad").map(|p| p.label), Some("Mullvad"));
        assert_eq!(get("  NordVPN ").map(|p| p.name), Some("nordvpn"));
        assert_eq!(get("pia").map(|p| p.name), Some("private internet access"));
        assert_eq!(get("PIA").map(|p| p.label), Some("Private Internet Access"));
        assert!(
            get("custom").is_none(),
            "needs a config file the UI does not take"
        );
        assert!(get("").is_none());
        assert!(get("nope").is_none());
    }

    #[test]
    fn the_table_has_gluetuns_providers_types_and_port_forwarding() {
        assert_eq!(ALL.len(), 23);
        let wireguard: Vec<&str> = ALL
            .iter()
            .filter(|p| p.types.contains(&"wireguard"))
            .map(|p| p.name)
            .collect();
        assert_eq!(
            wireguard,
            [
                "airvpn",
                "fastestvpn",
                "ivpn",
                "mullvad",
                "nordvpn",
                "protonvpn",
                "surfshark",
                "windscribe"
            ]
        );
        let forwarding: Vec<&str> = ALL
            .iter()
            .filter(|p| p.port_forwarding)
            .map(|p| p.name)
            .collect();
        assert_eq!(
            forwarding,
            [
                "perfect privacy",
                "private internet access",
                "privatevpn",
                "protonvpn"
            ]
        );
        assert!(ALL.iter().all(|p| p.types[0] == "openvpn"));
    }
}
