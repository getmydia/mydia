//! Reads the container entrypoint's `preflight` file
//! (`Mydia.Vpn.Preflight`): `key=ok|missing` lines describing what the
//! container grants the VPN. A key that is absent reads as ok; only an
//! explicit `missing` blocks, and `src_valid_mark` never does.

use std::path::Path;

/// A preflight failure that blocks the VPN.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreflightReason {
    MissingNetAdmin,
    MissingTun,
    MissingSysAdmin,
    MissingPasta,
    VpnExecUnusable,
    MydiaIsRoot,
    /// Off Linux: the built-in VPN exists only in the Linux container image.
    UnsupportedPlatform,
}

impl PreflightReason {
    /// Every reason the preflight can block with (`reasons/0`), plus
    /// [`Self::UnsupportedPlatform`].
    // SIMPLIFIED(vpn): Elixir has no native builds; unsupported_platform is a
    // port-only reason.
    pub const ALL: [Self; 7] = [
        Self::MissingNetAdmin,
        Self::MissingTun,
        Self::MissingSysAdmin,
        Self::MissingPasta,
        Self::VpnExecUnusable,
        Self::MydiaIsRoot,
        Self::UnsupportedPlatform,
    ];

    /// The reason code used internally and in log descriptions.
    pub fn code(self) -> &'static str {
        match self {
            Self::MissingNetAdmin => "missing_net_admin",
            Self::MissingTun => "missing_tun",
            Self::MissingSysAdmin => "missing_sys_admin",
            Self::MissingPasta => "missing_pasta",
            Self::VpnExecUnusable => "vpn_exec_unusable",
            Self::MydiaIsRoot => "mydia_is_root",
            Self::UnsupportedPlatform => "unsupported_platform",
        }
    }
}

const KEYS: &[&str] = &[
    "net_admin",
    "tun",
    "sys_admin",
    "pasta",
    "vpn_exec",
    "mydia_uid",
    "src_valid_mark",
];

/// The parsed preflight state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preflight {
    values: Vec<(String, bool)>,
}

impl Preflight {
    /// Whether the named capability is explicitly missing.
    fn missing(&self, key: &str) -> bool {
        self.values
            .iter()
            .any(|(name, missing)| name == key && *missing)
    }

    /// Every blocking key that is missing, in the setup card's order.
    pub fn missing_keys(&self) -> Vec<String> {
        KEYS.iter()
            .filter(|key| **key != "src_valid_mark" && self.missing(key))
            .map(|key| (*key).to_owned())
            .collect()
    }

    /// The first blocking reason, or `None` (`blocking_reason/1`).
    pub fn blocking_reason(&self) -> Option<PreflightReason> {
        if self.missing("net_admin") {
            Some(PreflightReason::MissingNetAdmin)
        } else if self.missing("tun") {
            Some(PreflightReason::MissingTun)
        } else if self.missing("sys_admin") {
            Some(PreflightReason::MissingSysAdmin)
        } else if self.missing("pasta") {
            Some(PreflightReason::MissingPasta)
        } else if self.missing("vpn_exec") {
            Some(PreflightReason::VpnExecUnusable)
        } else if self.missing("mydia_uid") {
            Some(PreflightReason::MydiaIsRoot)
        } else {
            None
        }
    }
}

/// Why the preflight file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreflightError {
    /// No file: the entrypoint has not run yet, or this is not the container.
    Absent,
    /// The file exists but cannot be read.
    Unreadable(String),
}

/// Reads `<dir>/preflight` (`read/1`).
pub fn read(dir: &Path) -> Result<Preflight, PreflightError> {
    match std::fs::read_to_string(dir.join("preflight")) {
        Ok(body) => Ok(parse(&body)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(PreflightError::Absent),
        Err(error) => Err(PreflightError::Unreadable(posix_error(&error))),
    }
}

/// Parses preflight file contents.
pub fn parse(body: &str) -> Preflight {
    let mut lines: Vec<(String, String)> = Vec::new();
    for line in body.lines().filter(|line| !line.trim().is_empty()) {
        let trimmed = line.trim();
        let (key, value) = trimmed.split_once('=').unwrap_or((trimmed, ""));
        lines.push((key.to_owned(), value.to_owned()));
    }
    let values = KEYS
        .iter()
        .map(|key| {
            let missing = lines
                .iter()
                .any(|(name, value)| name == key && value == "missing");
            ((*key).to_owned(), missing)
        })
        .collect();
    Preflight { values }
}

fn posix_error(error: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::NotFound => "enoent".to_owned(),
        ErrorKind::PermissionDenied => "eacces".to_owned(),
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;

    #[test]
    fn parses_missing_keys_and_ignores_the_rest() {
        let preflight = parse(
            "net_admin=ok\ntun=missing\nsys_admin=ok\npasta=ok\nvpn_exec=ok\nmydia_uid=ok\nsrc_valid_mark=missing\nextra=missing\n",
        );
        assert_eq!(
            preflight.blocking_reason(),
            Some(PreflightReason::MissingTun)
        );

        // src_valid_mark never blocks; absent keys read as ok.
        let none = parse("src_valid_mark=missing\n");
        assert_eq!(none.blocking_reason(), None);

        assert_eq!(
            parse("net_admin=missing\ntun=missing").blocking_reason(),
            Some(PreflightReason::MissingNetAdmin)
        );
        assert_eq!(
            parse("net_admin=ok\ntun=ok\nsys_admin=missing").blocking_reason(),
            Some(PreflightReason::MissingSysAdmin)
        );
        assert_eq!(
            parse("pasta=missing").blocking_reason(),
            Some(PreflightReason::MissingPasta)
        );
        assert_eq!(
            parse("vpn_exec=missing").blocking_reason(),
            Some(PreflightReason::VpnExecUnusable)
        );
        assert_eq!(
            parse("mydia_uid=missing").blocking_reason(),
            Some(PreflightReason::MydiaIsRoot)
        );
        // A bare key is blank, not missing.
        assert_eq!(parse("tun\n").blocking_reason(), None);
    }

    #[test]
    fn read_reports_absent_and_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read(dir.path()), Err(PreflightError::Absent));
        std::fs::write(dir.path().join("preflight"), "tun=missing\n").unwrap();
        assert_eq!(
            read(dir.path()).unwrap().blocking_reason(),
            Some(PreflightReason::MissingTun)
        );
    }
}
