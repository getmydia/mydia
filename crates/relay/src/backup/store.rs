//! `MetadataRelay.Backup.Store`: the encrypted slot files under `BACKUP_DIR`.
//!
//! Paths handed in and out are relative to that directory and `/`-separated
//! (`<vault_id>/<slot_id>-<seq>-<gen>.bin`), as stored in `backup_slots.path`.
//! Vault and slot ids and generations are validated as lowercase hex before
//! they become a path segment, so none can climb out of the root. Bodies are
//! already compressed ciphertext, so nothing is gzipped here.
//!
//! A file is written to `<name>.tmp` and renamed into place, so a reader
//! never sees half of one.

use std::io;
use std::path::{Path, PathBuf};

use mydia_core::error::{Classify, ErrorKind};

use crate::config::Config;
use crate::player_logs::store::lower_hex;

/// A path segment that is not lowercase hex (Elixir raises `ArgumentError`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StoreError {
    #[error("expected lowercase hex id, got: {0:?}")]
    NotHex(String),
}

impl Classify for StoreError {
    fn kind(&self) -> ErrorKind {
        ErrorKind::Invalid
    }
}

/// `Store.slot_path/4`: the file of `slot_id` at `seq`, generation `gen`.
///
/// A slot id can come back after its member is removed (slot ids derive from
/// signers), and its seq then restarts at 1, so `gen` keeps a new file from
/// ever taking a path that a cleanup still running for the old one could
/// delete.
pub fn slot_path(
    vault_id: &str,
    slot_id: &str,
    seq: i64,
    gen_: &str,
) -> Result<String, StoreError> {
    validate_hex(vault_id)?;
    validate_hex(slot_id)?;
    validate_hex(gen_)?;
    Ok(format!("{vault_id}/{slot_id}-{seq}-{gen_}.bin"))
}

/// `Store.new_gen/0`: 8 random bytes as lowercase hex.
pub fn new_gen() -> String {
    let bytes: [u8; 8] = rand::random();
    lower_hex(&bytes)
}

fn validate_hex(id: &str) -> Result<(), StoreError> {
    if !id.is_empty() && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        Ok(())
    } else {
        Err(StoreError::NotHex(id.to_owned()))
    }
}

/// The backup directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(root: impl Into<PathBuf>) -> Store {
        Store { root: root.into() }
    }

    /// The store at `BACKUP_DIR`.
    pub fn from_config(config: &Config) -> Store {
        Store::new(config.backup_dir.clone())
    }

    /// `Store.root/0`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The absolute path of `relative`.
    pub fn absolute(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }

    /// `Store.write/2`: [`Store::stage`] then [`Staged::commit`].
    pub fn write(&self, relative: &str, bytes: &[u8]) -> io::Result<()> {
        self.stage(relative, bytes)?.commit()
    }

    /// The first half of a write: creates the directory and writes
    /// `<name>.tmp`. Nothing exists under the final name until
    /// [`Staged::commit`]; a dropped [`Staged`] removes the `.tmp`.
    pub fn stage(&self, relative: &str, bytes: &[u8]) -> io::Result<Staged> {
        let final_path = self.absolute(relative);
        let mut tmp = final_path.clone().into_os_string();
        tmp.push(".tmp");
        let staged = Staged {
            tmp: PathBuf::from(tmp),
            final_path,
            done: false,
        };
        if let Some(dir) = staged.final_path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&staged.tmp, bytes)?;
        Ok(staged)
    }

    /// `Store.read/1`. Any failure is Elixir's `{:error, :enoent}`.
    pub fn read(&self, relative: &str) -> io::Result<Vec<u8>> {
        std::fs::read(self.absolute(relative))
    }

    /// `Store.delete/1`: removes one file; a missing one is fine.
    pub fn delete(&self, relative: &str) {
        let _ = std::fs::remove_file(self.absolute(relative));
    }

    /// `Store.delete_vault_dir/1`: removes every file of the vault.
    pub fn delete_vault_dir(&self, vault_id: &str) -> Result<(), StoreError> {
        validate_hex(vault_id)?;
        let _ = std::fs::remove_dir_all(self.root.join(vault_id));
        Ok(())
    }
}

/// A `.tmp` file waiting for its rename.
#[derive(Debug)]
pub struct Staged {
    tmp: PathBuf,
    final_path: PathBuf,
    done: bool,
}

impl Staged {
    /// The `.tmp` file.
    pub fn tmp_path(&self) -> &Path {
        &self.tmp
    }

    /// The name the file takes on commit.
    pub fn final_path(&self) -> &Path {
        &self.final_path
    }

    /// Renames the `.tmp` into place.
    pub fn commit(mut self) -> io::Result<()> {
        std::fs::rename(&self.tmp, &self.final_path)?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
}
