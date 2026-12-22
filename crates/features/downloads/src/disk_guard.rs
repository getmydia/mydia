//! `Mydia.Downloads.Queue.DiskGuard`: refuses a grab the built-in client's
//! download volume cannot hold, keeping `min_free_space_bytes` free.
//!
//! Anything unmeasurable passes: another client, no reserve, an unknown
//! size, or a volume whose free space cannot be read. Runs just before the
//! add.

#![expect(
    clippy::expect_used,
    reason = "static regular expressions are compile-time constants"
)]

use std::sync::LazyLock;
use std::time::Duration;

use mydia_indexers::model::SearchResult;
use regex::Regex;
use tokio::process::Command;

use crate::error::DownloadsError;
use crate::model::ClientConfig;
use crate::wanted_files::WantedFiles;

/// The disk reserve is set in decimal gigabytes (`min_free_space_gb`).
pub const GB: u64 = 1_000_000_000;

/// Each `df` gets this long: a hung network mount blocks forever otherwise.
const DF_TIMEOUT: Duration = Duration::from_secs(5);

/// The built-in client's download volume and reserve (Elixir
/// `BuiltIn.runtime().config`'s `download_path` and `min_free_space_bytes`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltInDisk {
    pub download_path: String,
    pub reserve_bytes: u64,
}

/// The bytes the add would download (`DiskGuard.space_needed/2`): the
/// selection's, else the release size.
#[must_use]
pub fn space_needed(selection: Option<&WantedFiles>, result: &SearchResult) -> Option<u64> {
    if let Some(selection) = selection {
        return Some(u64::try_from(selection.selected_bytes).unwrap_or(0));
    }
    if result.size > 0 {
        return Some(u64::try_from(result.size).unwrap_or(0));
    }
    None
}

/// `DiskSpace.format_gb/1`: decimal gigabytes with one decimal.
#[must_use]
pub fn format_gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GB as f64)
}

/// The refusal message when `needed + reserve > free`; `None` when it fits.
#[must_use]
pub fn refusal(needed: u64, free: u64, reserve: u64) -> Option<String> {
    if needed.saturating_add(reserve) > free {
        Some(format!(
            "Not enough space on the download volume: needs {}, {} free, {} GB kept free",
            format_gb(needed),
            format_gb(free),
            reserve / GB
        ))
    } else {
        None
    }
}

/// `DiskGuard.check/4`. `client` is the chosen client's config; only the
/// managed built-in client is guarded.
pub async fn check(
    client: &ClientConfig,
    selection: Option<&WantedFiles>,
    result: &SearchResult,
    built_in: &BuiltInDisk,
) -> Result<(), DownloadsError> {
    if !client.is_managed() || built_in.reserve_bytes == 0 {
        return Ok(());
    }
    let Some(needed) = space_needed(selection, result) else {
        return Ok(());
    };
    let path = built_in.download_path.as_str();
    match free_bytes(path).await {
        Ok(free) => {
            if let Some(message) = refusal(needed, free, built_in.reserve_bytes) {
                Err(DownloadsError::conflict(message))
            } else {
                Ok(())
            }
        }
        Err(reason) => {
            tracing::warn!(
                path = %path,
                reason = %reason,
                "Could not measure free space; skipping the disk guard"
            );
            Ok(())
        }
    }
}

/// Free bytes available to unprivileged writers on the volume holding
/// `path` (`DiskSpace.free_bytes/1`).
pub async fn free_bytes(path: &str) -> Result<u64, String> {
    let run = Command::new("df")
        .args(["-Pk", "--", path])
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(DF_TIMEOUT, run)
        .await
        .map_err(|_| format!("df timed out after {}s", DF_TIMEOUT.as_secs()))?
        .map_err(|error| format!("df unavailable: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "df failed ({}) {}",
            output.status,
            String::from_utf8_lossy(&output.stdout).trim()
        ));
    }
    parse_free(&String::from_utf8_lossy(&output.stdout))
}

/// Parses the last non-empty `df -Pk` line. The filesystem source and mount
/// point can both contain spaces, so the numbers are found by the Capacity
/// column that ends them rather than by position.
pub fn parse_free(output: &str) -> Result<u64, String> {
    static DATA_ROW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|\s)(-?\d+)\s+(-?\d+)\s+(-?\d+)\s+(?:-?\d+|-)%(?:\s|$)")
            .expect("static pattern")
    });
    let line = output
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .ok_or_else(|| format!("unparseable: {output}"))?;
    let captures = DATA_ROW
        .captures(line)
        .ok_or_else(|| format!("unparseable: {line}"))?;
    let available = captures
        .get(3)
        .and_then(|value| value.as_str().parse::<i64>().ok())
        .ok_or_else(|| format!("unparseable: {line}"))?;
    Ok(u64::try_from(available.max(0))
        .unwrap_or(0)
        .saturating_mul(1024))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DF: &str = "Filesystem     1024-blocks      Used Available Capacity Mounted on\n\
/dev/sda1          100000000  40000000  60000000      40% /data/downloads\n";
    const DF_SPACED_MOUNT: &str = "Filesystem 1024-blocks Used Available Capacity Mounted on\n\
//nas/Media Files 1000000 400000 600000 40% /mnt/media disk\n";

    #[test]
    fn parses_df_available_bytes() {
        assert_eq!(parse_free(DF).unwrap(), 60_000_000 * 1024);
        assert_eq!(parse_free(DF_SPACED_MOUNT).unwrap(), 600_000 * 1024);
        assert_eq!(
            parse_free("Filesystem 1K-blocks Used Available Capacity Mounted on\n/dev/sda1 100 0 -5 100% /\n")
                .unwrap(),
            0
        );
        assert!(parse_free("").is_err());
        assert!(parse_free("Filesystem\n/dev/sda1 1 2").is_err());
    }

    #[test]
    fn refuses_only_when_needed_plus_reserve_exceeds_free() {
        let message = refusal(1_000_000_000, 2_000_000_000, 5_000_000_000).unwrap();
        assert!(message.contains("needs 1.0 GB"), "{message}");
        assert!(message.contains("2.0 GB free"), "{message}");
        assert!(message.contains("5 GB kept free"), "{message}");
        assert!(refusal(1, 5_000_000_001, 5_000_000_000).is_none());
    }
}
