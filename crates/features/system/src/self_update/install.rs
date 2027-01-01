//! Replacing the server's program with the one from a release.
//!
//! Everything happens in `.mydia-update` beside the program, so the last step
//! is a rename on one file system: the program is the old one or the new one,
//! never half of either. The old one stays as `mydia.previous`.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use mydia_net::Client;

use super::UpdateError;
use super::release::{Asset, ReleaseSource};
use crate::tools::archive::{extract_file, verify_sha256};

const STAGE_DIR: &str = ".mydia-update";
const DOWNLOAD_TIMEOUT: Duration = Duration::from_mins(30);
const MAX_ARCHIVE_BYTES: usize = 1024 * 1024 * 1024;
const MAX_BINARY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const TRIAL_TIMEOUT: Duration = Duration::from_mins(1);

/// Downloads `version`, checks it and puts it in place of `program`.
pub async fn install(
    net: &Client,
    source: &ReleaseSource,
    asset: Asset,
    version: &str,
    program: &Path,
) -> Result<(), UpdateError> {
    let stage = Stage::open(program)?;
    let checksum = source.checksum(net, version, &asset).await?;
    let archive = stage.dir.join(asset.name);
    net.download_to_file(
        &source.archive_url(version, &asset),
        &archive,
        DOWNLOAD_TIMEOUT,
        MAX_ARCHIVE_BYTES,
    )
    .await?;
    let version = version.to_owned();
    let program = program.to_path_buf();
    tokio::task::spawn_blocking(move || {
        verify_sha256(&archive, &checksum)?;
        let new = stage.dir.join(asset.binary);
        extract_file(&archive, asset.kind, asset.binary, &new, MAX_BINARY_BYTES)?;
        // On disk before the rename, so a power cut cannot leave an empty file.
        File::options().write(true).open(&new)?.sync_all()?;
        try_out(&new, &version)?;
        swap(&new, &program, &stage.dir)
    })
    .await
    .map_err(|error| UpdateError::Io(error.to_string()))?
}

/// Whether this process may replace `program`: it can create files beside it.
pub fn can_replace(program: &Path) -> bool {
    let Some(dir) = program.parent() else {
        return false;
    };
    let probe = dir.join(format!(".mydia-write-test-{}", std::process::id()));
    let writable = File::create_new(&probe).is_ok();
    let _ = std::fs::remove_file(&probe);
    writable
}

/// Where the program that `program` replaced is kept.
pub fn previous_path(program: &Path) -> PathBuf {
    let extension = match program.extension() {
        Some(extension) => format!("previous.{}", extension.to_string_lossy()),
        None => "previous".to_owned(),
    };
    program.with_extension(extension)
}

/// The staging directory, held by a lock so the server and `mydia update`
/// never work in it together. Removed on drop.
#[derive(Debug)]
struct Stage {
    dir: PathBuf,
    lock: Option<File>,
}

impl Stage {
    fn open(program: &Path) -> Result<Self, UpdateError> {
        let parent = program
            .parent()
            .ok_or_else(|| UpdateError::Io(format!("{} has no folder", program.display())))?;
        let dir = parent.join(STAGE_DIR);
        std::fs::create_dir_all(&dir)?;
        let lock_path = dir.join("lock");
        let lock = File::create(&lock_path)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(UpdateError::AlreadyRunning),
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        // What an interrupted update left.
        for entry in std::fs::read_dir(&dir)?.flatten() {
            if entry.path() != lock_path {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Ok(Self {
            dir,
            lock: Some(lock),
        })
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        drop(self.lock.take());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Runs the new program once. A build this machine cannot run, or one that is
/// not the promised version, must not replace a program that works.
fn try_out(new: &Path, version: &str) -> Result<(), UpdateError> {
    let output = version_output(new).map_err(|error| UpdateError::DoesNotRun(error.to_string()))?;
    let printed = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(UpdateError::DoesNotRun(format!(
            "{}: {stderr}",
            output.status
        )));
    }
    // `mydia <version>*<commit>`.
    let reported = printed
        .strip_prefix("mydia ")
        .map(|rest| rest.split_once('*').map_or(rest, |(version, _)| version));
    if reported == Some(version) {
        Ok(())
    } else {
        Err(UpdateError::DoesNotRun(format!(
            "it reports {printed:?} instead of version {version}"
        )))
    }
}

fn version_output(program: &Path) -> std::io::Result<Output> {
    let deadline = Instant::now() + TRIAL_TIMEOUT;
    let mut child = loop {
        match Command::new(program)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            // A child forked elsewhere in this process can hold the file we
            // just wrote open until it execs.
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(50));
            }
            started => break started?,
        }
    };
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other("it does not answer --version"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output()
}

#[cfg(unix)]
fn swap(new: &Path, program: &Path, _stage: &Path) -> Result<(), UpdateError> {
    let previous = previous_path(program);
    match std::fs::remove_file(&previous) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    // Some file systems have no hard links.
    if std::fs::hard_link(program, &previous).is_err() {
        std::fs::copy(program, &previous)?;
    }
    std::fs::rename(new, program)?;
    Ok(())
}

/// Windows refuses to overwrite or delete a running program but lets it be
/// renamed.
#[cfg(not(unix))]
fn swap(new: &Path, program: &Path, stage: &Path) -> Result<(), UpdateError> {
    let previous = previous_path(program);
    if previous.exists() {
        std::fs::rename(&previous, stage.join("replaced.exe"))?;
    }
    std::fs::rename(program, &previous)?;
    if let Err(error) = std::fs::rename(new, program) {
        if let Err(restore) = std::fs::rename(&previous, program) {
            tracing::error!(error = %restore, "could not put the previous program back");
        }
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_previous_program_keeps_its_extension() {
        assert_eq!(
            previous_path(Path::new("/opt/mydia/mydia")),
            Path::new("/opt/mydia/mydia.previous")
        );
        assert_eq!(
            previous_path(Path::new("dir/mydia.exe")),
            Path::new("dir/mydia.previous.exe")
        );
    }

    #[test]
    fn two_updates_never_share_the_staging_directory() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("mydia");
        let first = Stage::open(&program).unwrap();
        assert!(matches!(
            Stage::open(&program),
            Err(UpdateError::AlreadyRunning)
        ));
        drop(first);
        assert!(!dir.path().join(STAGE_DIR).exists());
        Stage::open(&program).unwrap();
    }
}
