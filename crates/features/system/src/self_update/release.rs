//! Finding the newest server release and the archive for this machine.

use std::cmp::Ordering;
use std::time::Duration;

use mydia_config::Config;
use mydia_net::Client;
use serde_json::Value;

use super::UpdateError;
use crate::tools::ArchiveKind;
use crate::update_check::{compare_semver, parse_semver};

const RELEASES_API: &str = "https://api.github.com/repos/getmydia/mydia/releases";
const DOWNLOADS: &str = "https://github.com/getmydia/mydia/releases/download";
const CHECKSUMS: &str = "SHA256SUMS";
const PAGE_SIZE: usize = 50;
const MAX_PAGES: usize = 10;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Where releases come from: GitHub, or a server with the same two routes
/// (`<url>/releases`, `<url>/download/<tag>/<file>`) that `MYDIA_UPDATE_URL`
/// names, for tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseSource {
    releases: String,
    downloads: String,
}

impl ReleaseSource {
    pub fn from_config(config: &Config) -> Self {
        match config.env_value("MYDIA_UPDATE_URL").map(str::trim) {
            Some(url) if !url.is_empty() => Self::at(url),
            _ => Self {
                releases: RELEASES_API.to_owned(),
                downloads: DOWNLOADS.to_owned(),
            },
        }
    }

    /// The source served at `base`.
    pub fn at(base: &str) -> Self {
        let base = base.trim_end_matches('/');
        Self {
            releases: format!("{base}/releases"),
            downloads: format!("{base}/download"),
        }
    }

    fn file_url(&self, version: &str, file: &str) -> String {
        format!("{}/v{version}/{file}", self.downloads)
    }

    pub(super) fn archive_url(&self, version: &str, asset: &Asset) -> String {
        self.file_url(version, asset.name)
    }

    /// The newest release that carries `asset` and is newer than `current`.
    /// Only a server already on a prerelease is offered prereleases, as the
    /// metadata relay's update check does.
    pub async fn newest(
        &self,
        net: &Client,
        current: &str,
        asset: &Asset,
    ) -> Result<Option<String>, UpdateError> {
        // Newest first, so the first page with a match has the newest one.
        for page in 1..=MAX_PAGES {
            let url = format!("{}?per_page={PAGE_SIZE}&page={page}", self.releases);
            let body = net.get_json(&url, REQUEST_TIMEOUT).await?;
            let newest = newest_in(&body, current, asset.name);
            if newest.is_some() || body.as_array().map_or(0, Vec::len) < PAGE_SIZE {
                return Ok(newest);
            }
        }
        Ok(None)
    }

    /// The SHA-256 that the release's `SHA256SUMS` lists for `asset`.
    pub(super) async fn checksum(
        &self,
        net: &Client,
        version: &str,
        asset: &Asset,
    ) -> Result<String, UpdateError> {
        let sums = net
            .get_text(&self.file_url(version, CHECKSUMS), REQUEST_TIMEOUT)
            .await?;
        checksum_in(&sums, asset.name).ok_or(UpdateError::NoChecksum(asset.name))
    }
}

/// One platform's server archive (`scripts/package-server.sh`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Asset {
    pub name: &'static str,
    pub kind: ArchiveKind,
    /// The program inside the archive.
    pub binary: &'static str,
}

/// The archive for the machine this server was built for, if releases have one.
pub fn asset_for_current_platform() -> Option<Asset> {
    asset_for(std::env::consts::OS, std::env::consts::ARCH)
}

fn asset_for(os: &str, arch: &str) -> Option<Asset> {
    let tar = |name| Asset {
        name,
        kind: ArchiveKind::TarGz,
        binary: "mydia",
    };
    match (os, arch) {
        ("linux", "x86_64") => Some(tar("mydia-server-linux-x64.tar.gz")),
        ("linux", "aarch64") => Some(tar("mydia-server-linux-arm64.tar.gz")),
        ("macos", "aarch64") => Some(tar("mydia-server-macos-arm64.tar.gz")),
        ("windows", "x86_64") => Some(Asset {
            name: "mydia-server-windows-x64.zip",
            kind: ArchiveKind::Zip,
            binary: "mydia.exe",
        }),
        _ => None,
    }
}

fn newest_in(releases: &Value, current: &str, asset: &str) -> Option<String> {
    let allow_prerelease = parse_semver(current)?.pre.is_some();
    let mut newest: Option<&str> = None;
    for release in releases.as_array()? {
        if release["draft"].as_bool() != Some(false) {
            continue;
        }
        // The version becomes part of a URL, so nothing but a version passes.
        let Some(version) = release["tag_name"]
            .as_str()
            .and_then(|tag| tag.strip_prefix('v'))
            .filter(|version| is_plain_version(version))
        else {
            continue;
        };
        let prerelease = parse_semver(version).is_none_or(|v| v.pre.is_some())
            || release["prerelease"].as_bool() == Some(true);
        if prerelease && !allow_prerelease {
            continue;
        }
        let has_asset = release["assets"]
            .as_array()
            .is_some_and(|assets| assets.iter().any(|a| a["name"].as_str() == Some(asset)));
        if has_asset
            && compare_semver(version, newest.unwrap_or(current)) == Some(Ordering::Greater)
        {
            newest = Some(version);
        }
    }
    newest.map(str::to_owned)
}

fn is_plain_version(version: &str) -> bool {
    parse_semver(version).is_some()
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn checksum_in(sums: &str, asset: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, name) = line.split_once(char::is_whitespace)?;
        let listed = name.trim_start().trim_start_matches('*').trim_end();
        (listed == asset && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ASSET: &str = "mydia-server-linux-x64.tar.gz";

    fn release(tag: &str, prerelease: bool, assets: &[&str]) -> Value {
        let assets: Vec<Value> = assets.iter().map(|name| json!({ "name": name })).collect();
        json!({ "tag_name": tag, "draft": false, "prerelease": prerelease, "assets": assets })
    }

    #[test]
    fn a_stable_server_is_offered_stable_releases_only() {
        let releases = json!([
            release("v1.2.0-beta.1", true, &[ASSET]),
            release("v1.1.0", false, &[ASSET]),
            release("v1.0.1", false, &[ASSET]),
        ]);
        assert_eq!(
            newest_in(&releases, "1.0.0", ASSET).as_deref(),
            Some("1.1.0")
        );
        assert_eq!(newest_in(&releases, "1.1.0", ASSET), None);
    }

    #[test]
    fn a_beta_server_is_offered_newer_betas_and_the_final_release() {
        let mut list = vec![
            release("v1.0.0-beta.9", true, &[ASSET]),
            release("v1.0.0-beta.10", true, &[ASSET]),
        ];
        assert_eq!(
            newest_in(&json!(list), "1.0.0-beta.6", ASSET).as_deref(),
            Some("1.0.0-beta.10")
        );
        list.push(release("v1.0.0", false, &[ASSET]));
        assert_eq!(
            newest_in(&json!(list), "1.0.0-beta.6", ASSET).as_deref(),
            Some("1.0.0")
        );
    }

    #[test]
    fn other_tags_drafts_and_releases_without_the_archive_are_skipped() {
        let mut draft = release("v3.0.0", false, &[ASSET]);
        draft["draft"] = json!(true);
        let releases = json!([
            draft,
            release("relay-v9.0.0", false, &[ASSET]),
            release("v2.0.0", false, &["mydia-server-windows-x64.zip"]),
            release("v2.0.0-a/../../x", false, &[ASSET]),
            release("v1.0.0", false, &[ASSET]),
        ]);
        assert_eq!(
            newest_in(&releases, "1.0.0-beta.1", ASSET).as_deref(),
            Some("1.0.0")
        );
        assert_eq!(newest_in(&json!({}), "1.0.0", ASSET), None);
    }

    #[test]
    fn checksums_are_matched_by_exact_file_name() {
        let hash = "a".repeat(64);
        let sums = format!("{}  other.tar.gz\n{hash}  {ASSET}\n", "b".repeat(64));
        assert_eq!(checksum_in(&sums, ASSET), Some(hash));
        assert_eq!(checksum_in(&sums, "linux-x64.tar.gz"), None);
        assert_eq!(checksum_in(&format!("short  {ASSET}"), ASSET), None);
    }

    #[test]
    fn every_packaged_platform_has_an_archive() {
        let script = include_str!("../../../../../scripts/package-server.sh");
        for (os, arch, platform) in [
            ("linux", "x86_64", "linux-x64"),
            ("linux", "aarch64", "linux-arm64"),
            ("macos", "aarch64", "macos-arm64"),
            ("windows", "x86_64", "windows-x64"),
        ] {
            assert!(script.contains(platform), "{platform}");
            let name = asset_for(os, arch).map(|asset| asset.name);
            assert!(
                name.is_some_and(|name| name.contains(platform)),
                "{platform}"
            );
        }
        assert_eq!(asset_for("macos", "x86_64"), None);
    }
}
