//! Bringing the database up to this version, as `mydia serve` and the CLI
//! commands do before anything reads it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use mydia_db::{Backend, Db, MigrateOutcome, Migration, migrate};
use mydia_elixir_upgrade::Dirs;

use crate::BootError;

/// A volume of the official image.
const VOLUME: &str = "/data";

/// Upgrades a database an older Elixir mydia left behind, then applies this
/// server's migrations. `location` is the SQLite file. Returns what
/// [`migrate`] does.
///
/// A database that is refused is neither changed nor backed up. A backup that
/// fails does not stop the boot (`Mydia.Release.MigrationBackup`).
pub(crate) async fn prepare_database(
    db: &Db,
    location: &str,
    env: &HashMap<String, String>,
    data_root: &Path,
    migrations: Vec<Migration>,
) -> Result<(MigrateOutcome, Vec<String>), BootError> {
    let upgrade = mydia_elixir_upgrade::check(db).await?;
    let backup_path = (db.backend() == Backend::Sqlite).then_some(location);
    mydia_db::backup::boot_backup(db, backup_path, env, &migrations).await;
    if let Some(upgrade) = upgrade {
        let configured = env.get("MYDIA_DATA_DIR").filter(|dir| !dir.is_empty());
        let volume = Path::new(VOLUME);
        let dirs = Dirs {
            configured: configured.map(PathBuf::from),
            volume: volume.is_dir().then(|| volume.to_owned()),
            fallback: data_root.to_owned(),
        };
        upgrade.run(db, &dirs).await?;
    }
    Ok(migrate(db, migrations).await?)
}
