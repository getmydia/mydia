//! Pauses the built-in client's downloading torrents when the download
//! volume drops below the reserve, and resumes exactly those once there is
//! room again (`Mydia.Downloads.BuiltIn.SpaceGuard`).
//!
//! * Below the reserve, every downloading torrent is paused and its info hash
//!   recorded in `<state_dir>/space-paused`.
//! * Above the reserve plus 1 GiB, the recorded torrents are resumed.
//! * In between nothing changes, so it does not flap.
//!
//! A recorded torrent found downloading while low was resumed by hand: it is
//! dropped from the record and left alone until the next low crossing. The
//! record survives a restart, and a failed write of it is retried at the
//! start of every check. Low space never blocks the client: imports,
//! removals and seeding carry on.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::time::Instant;

use super::status::{DiskState, StatusCell};
use crate::disk_guard::{GB, format_gb};

/// The recovery gap is binary, the reserve itself decimal gigabytes.
const GIB: u64 = 1024 * 1024 * 1024;
const RECORD_FILE: &str = "space-paused";
const WARN_EVERY: Duration = Duration::from_hours(1);
pub(super) const INTERVAL: Duration = Duration::from_mins(1);

/// What the guard reads and does outside itself.
#[async_trait::async_trait]
pub trait Ports: Send + Sync {
    /// The reserve in force now: it changes without a restart.
    fn reserve(&self) -> u64;
    async fn free_bytes(&self, path: &str) -> Result<u64, String>;
    /// `(info hash, downloading)` of every torrent.
    async fn list(&self) -> Result<Vec<(String, bool)>, String>;
    async fn pause(&self, id: &str) -> Result<(), String>;
    async fn resume(&self, id: &str) -> Result<(), String>;
    async fn write_record(&self, path: &Path, ids: &BTreeSet<String>) -> std::io::Result<()> {
        write_record_file(path, ids).await
    }
}

pub struct SpaceGuard<P> {
    ports: P,
    status: StatusCell,
    download_path: String,
    record_path: PathBuf,
    recorded: BTreeSet<String>,
    /// The record on disk lags `recorded` after a failed write.
    dirty: bool,
    exempt: BTreeSet<String>,
    last_warned: Option<Instant>,
}

impl<P: Ports> SpaceGuard<P> {
    pub async fn new(ports: P, status: StatusCell, download_path: &str, state_dir: &str) -> Self {
        let record_path = Path::new(state_dir).join(RECORD_FILE);
        let recorded = tokio::fs::read_to_string(&record_path)
            .await
            .map(|contents| {
                contents
                    .lines()
                    .filter(|line| !line.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        Self {
            ports,
            status,
            download_path: download_path.to_owned(),
            record_path,
            recorded,
            dirty: false,
            exempt: BTreeSet::new(),
            last_warned: None,
        }
    }

    /// Checks every `interval`, the first time after one.
    pub async fn run(mut self, interval: Duration) {
        loop {
            tokio::time::sleep(interval).await;
            self.check().await;
        }
    }

    pub async fn check(&mut self) {
        if self.dirty {
            self.write_record().await;
        }
        let reserve = self.ports.reserve();
        if reserve == 0 {
            self.recover().await;
            return;
        }
        match self.ports.free_bytes(&self.download_path).await {
            Ok(free) if free < reserve => self.low(free, reserve).await,
            Ok(free) if free > reserve.saturating_add(GIB) => self.recover().await,
            Ok(_) => {}
            Err(reason) => self.warn_unmeasurable(&reason),
        }
    }

    fn put_disk(&self, disk: DiskState) {
        self.status.update(|status| status.disk = disk);
    }

    /// The torrents, or `None` while the client is blocked or errors, which
    /// leaves everything for the next check.
    async fn torrents(&self) -> Option<Vec<(String, bool)>> {
        if self
            .status
            .get()
            .is_none_or(|status| status.blocking_reason().is_some())
        {
            return None;
        }
        self.ports
            .list()
            .await
            .inspect_err(|reason| {
                tracing::warn!(%reason, "Space guard could not list torrents");
            })
            .ok()
    }

    async fn low(&mut self, free: u64, reserve: u64) {
        self.put_disk(DiskState::Low {
            free: format_gb(free),
            reserve: format!("{} GB", reserve / GB),
        });
        let Some(torrents) = self.torrents().await else {
            return;
        };
        for (id, _) in torrents.into_iter().filter(|(_, downloading)| *downloading) {
            if self.recorded.remove(&id) {
                self.exempt.insert(id);
                self.write_record().await;
            } else if !self.exempt.contains(&id) {
                match self.ports.pause(&id).await {
                    Ok(()) => {
                        self.recorded.insert(id);
                        self.write_record().await;
                    }
                    Err(reason) => {
                        tracing::warn!(torrent = %id, %reason, "Space guard could not pause a torrent");
                    }
                }
            }
        }
    }

    async fn recover(&mut self) {
        self.exempt.clear();
        self.put_disk(DiskState::Ok);
        if self.recorded.is_empty() {
            return;
        }
        let Some(torrents) = self.torrents().await else {
            return;
        };
        for id in self.recorded.clone() {
            // One the client no longer has was removed meanwhile.
            let resumed = !torrents.iter().any(|(present, _)| *present == id)
                || match self.ports.resume(&id).await {
                    Ok(()) => true,
                    Err(reason) => {
                        tracing::warn!(torrent = %id, %reason, "Space guard could not resume a torrent");
                        false
                    }
                };
            if resumed {
                self.recorded.remove(&id);
            }
        }
        self.write_record().await;
    }

    fn warn_unmeasurable(&mut self, reason: &str) {
        if self
            .last_warned
            .is_none_or(|warned| warned.elapsed() >= WARN_EVERY)
        {
            tracing::warn!(path = %self.download_path, %reason, "Space guard could not measure free space");
            self.last_warned = Some(Instant::now());
        }
    }

    async fn write_record(&mut self) {
        let written = self
            .ports
            .write_record(&self.record_path, &self.recorded)
            .await;
        if let Err(error) = &written {
            tracing::warn!(path = %self.record_path.display(), %error, "Space guard could not update its record");
        }
        self.dirty = written.is_err();
    }
}

/// Writes the info hashes to a temporary file and renames it, so a crash
/// never leaves half a record. An empty set removes the file.
pub async fn write_record_file(path: &Path, ids: &BTreeSet<String>) -> std::io::Result<()> {
    if ids.is_empty() {
        return match tokio::fs::remove_file(path).await {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        };
    }
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let mut contents = String::new();
    for id in ids {
        contents.push_str(id);
        contents.push('\n');
    }
    tokio::fs::write(&temporary, contents).await?;
    tokio::fs::rename(&temporary, path).await
}
