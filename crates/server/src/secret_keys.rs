//! The two secret keys: `SECRET_KEY` (cookies, stream links, encrypted
//! two-factor secrets) and `JWT_SECRET_KEY` (access tokens).
//!
//! A key set in the environment or the config file is used as it is. Otherwise
//! the key saved in [`FILE_NAME`] is, and a new install generates and saves
//! one. A database that already has users never gets a new key: it would sign
//! everyone out, and authenticator codes would stop working.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use mydia_config::{ConfigError, ServerConfig};
use mydia_db::{Db, DbError};
use rand::Rng as _;
use rand::distr::Alphanumeric;
use serde::{Deserialize, Serialize};

use crate::admin_channel::atomic_write;

/// Holds the generated keys, in the data root.
const FILE_NAME: &str = "secrets.json";

/// Locked while keys are generated; always empty.
const LOCK_NAME: &str = "secrets.json.lock";

/// Shortest accepted key, after trimming.
const MIN_SECRET_LEN: usize = 32;

/// Length of a generated key: letters and digits, about 381 bits.
const GENERATED_LEN: usize = 64;

const SECRET_KEY: &str = "SECRET_KEY";
const JWT_SECRET_KEY: &str = "JWT_SECRET_KEY";

/// What to do about a key that is neither set nor saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Missing {
    /// Generate it and save it.
    Generate,
    /// Fail with [`SecretKeysError::Missing`].
    Refuse,
    /// Go on without it, for commands that need no key.
    Leave,
}

/// Why the secret keys are not usable. Never holds a key.
#[derive(Debug, thiserror::Error)]
pub enum SecretKeysError {
    #[error(
        "{variable} is not set and {} does not hold it, but this database already has users. \
         Restore {} from your backup, or set {variable} to the value it had. A new key would \
         sign everyone out or stop authenticator codes from working.",
        path.display(),
        path.display()
    )]
    Missing {
        variable: &'static str,
        path: PathBuf,
    },
    #[error(
        "{} is not a valid key file. Restore it from your backup, or set SECRET_KEY and \
         JWT_SECRET_KEY to the values they had.",
        path.display()
    )]
    Invalid { path: PathBuf },
    #[error("cannot read {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("cannot save the generated keys in {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
    #[error("cannot check for users: {0}")]
    Database(#[from] DbError),
}

/// The file's content: only generated keys.
#[derive(Default, Serialize, Deserialize)]
struct SavedKeys {
    #[serde(skip_serializing_if = "Option::is_none")]
    secret_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    jwt_secret_key: Option<String>,
}

fn char_count(value: Option<&str>) -> usize {
    value.map_or(0, |s| s.trim().chars().count())
}

/// Refuses a key that is set but shorter than [`MIN_SECRET_LEN`], as Elixir
/// does in production. The value is never echoed. A blank key counts as unset.
pub(crate) fn check_set(
    server: &ServerConfig,
    env: &HashMap<String, String>,
) -> Result<(), ConfigError> {
    for (key, variable, value) in [
        (
            "server.secret_key_base",
            SECRET_KEY,
            &server.secret_key_base,
        ),
        (
            "server.guardian_secret_key",
            JWT_SECRET_KEY,
            &server.guardian_secret_key,
        ),
    ] {
        if (1..MIN_SECRET_LEN).contains(&char_count(value.as_deref())) {
            // Name the deprecated variable when it holds the short value.
            let variable = mydia_config::deprecated_env_in_use(env)
                .into_iter()
                .find_map(|(old, new)| (new == variable).then_some(old))
                .unwrap_or(variable);
            return Err(ConfigError::Section {
                section: "server".to_owned(),
                message: format!(
                    "`{key}` (environment variable {variable}) must be set to at least \
                     {MIN_SECRET_LEN} characters"
                ),
            });
        }
    }
    Ok(())
}

/// Adds the keys `server` lacks to `env`, before anything changes `db`. A
/// database without users gets new keys; `missing` says what happens to one
/// with users whose keys are gone.
pub(crate) async fn prepare(
    db: &Db,
    server: &ServerConfig,
    env: &mut HashMap<String, String>,
    data_root: &Path,
    missing: Missing,
) -> Result<(), SecretKeysError> {
    if [&server.secret_key_base, &server.guardian_secret_key]
        .iter()
        .all(|key| char_count(key.as_deref()) > 0)
    {
        return Ok(());
    }
    let missing = if mydia_accounts::any_user(db).await? {
        missing
    } else {
        Missing::Generate
    };
    resolve(server, env, data_root, missing)
}

fn resolve(
    server: &ServerConfig,
    env: &mut HashMap<String, String>,
    data_root: &Path,
    missing: Missing,
) -> Result<(), SecretKeysError> {
    let path = data_root.join(FILE_NAME);
    let _lock = (missing == Missing::Generate).then(|| lock(data_root));
    let mut saved = read(&path)?;
    let mut generated = false;
    for (variable, set, saved) in [
        (SECRET_KEY, &server.secret_key_base, &mut saved.secret_key),
        (
            JWT_SECRET_KEY,
            &server.guardian_secret_key,
            &mut saved.jwt_secret_key,
        ),
    ] {
        if char_count(set.as_deref()) > 0 {
            continue;
        }
        let key = match (saved.as_ref(), missing) {
            (Some(key), _) => key.clone(),
            (None, Missing::Generate) => {
                generated = true;
                saved.insert(generate_key()).clone()
            }
            (None, Missing::Refuse) => return Err(SecretKeysError::Missing { variable, path }),
            (None, Missing::Leave) => continue,
        };
        env.insert(variable.to_owned(), key);
    }
    if generated {
        serde_json::to_vec_pretty(&saved)
            .map_err(io::Error::from)
            .and_then(|content| atomic_write(&path, &content))
            .map_err(|source| SecretKeysError::Write {
                path: path.clone(),
                source,
            })?;
        tracing::info!(
            path = %path.display(),
            "generated the secret keys of this install; back this file up with the database"
        );
    }
    Ok(())
}

/// Makes the server and a CLI command that start together on a new install
/// agree on one set of keys; held until the file is dropped. A file system
/// without locks (some network shares) goes without.
fn lock(data_root: &Path) -> Option<std::fs::File> {
    let locked = std::fs::File::create(data_root.join(LOCK_NAME))
        .and_then(|file| file.lock().map(|()| file));
    locked
        .inspect_err(|error| tracing::debug!(%error, "cannot lock the secret keys file"))
        .ok()
}

/// The saved keys; none when there is no file.
fn read(path: &Path) -> Result<SavedKeys, SecretKeysError> {
    let content = match std::fs::read(path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(SavedKeys::default()),
        Err(source) => {
            return Err(SecretKeysError::Read {
                path: path.to_owned(),
                source,
            });
        }
    };
    // The parse error is dropped: it may quote the content.
    serde_json::from_slice::<SavedKeys>(&content)
        .ok()
        .filter(|saved| {
            [&saved.secret_key, &saved.jwt_secret_key]
                .into_iter()
                .flatten()
                .all(|key| char_count(Some(key)) >= MIN_SECRET_LEN)
        })
        .ok_or_else(|| SecretKeysError::Invalid {
            path: path.to_owned(),
        })
}

fn generate_key() -> String {
    rand::rng()
        .sample_iter(Alphanumeric)
        .take(GENERATED_LEN)
        .map(char::from)
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        reason = "test: a setup or assertion failure must fail the test"
    )]

    use tempfile::TempDir;

    use super::*;

    type Env = HashMap<String, String>;

    fn unset() -> ServerConfig {
        ServerConfig::default()
    }

    fn saved(dir: &TempDir) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(dir.path().join(FILE_NAME)).unwrap()).unwrap()
    }

    fn generate(dir: &TempDir, server: &ServerConfig) -> Env {
        let mut env = Env::new();
        resolve(server, &mut env, dir.path(), Missing::Generate).unwrap();
        env
    }

    #[test]
    fn generates_and_saves_both_keys() {
        let dir = TempDir::new().unwrap();
        let env = generate(&dir, &unset());
        for name in [SECRET_KEY, JWT_SECRET_KEY] {
            let key = &env[name];
            assert_eq!(key.len(), 64);
            assert!(key.bytes().all(|b| b.is_ascii_alphanumeric()));
        }
        assert_ne!(env[SECRET_KEY], env[JWT_SECRET_KEY]);

        let mut again = Env::new();
        resolve(&unset(), &mut again, dir.path(), Missing::Refuse).unwrap();
        assert_eq!(again, env);
    }

    #[test]
    fn a_set_key_wins_and_is_not_saved() {
        let dir = TempDir::new().unwrap();
        let server = ServerConfig {
            secret_key_base: Some("s".repeat(40)),
            ..unset()
        };
        let env = generate(&dir, &server);
        assert_eq!(env.keys().collect::<Vec<_>>(), [JWT_SECRET_KEY]);
        let saved = saved(&dir);
        assert_eq!(saved["jwt_secret_key"], env[JWT_SECRET_KEY]);
        assert_eq!(saved.get("secret_key"), None);
    }

    #[test]
    fn blank_counts_as_unset() {
        for blank in ["", "   "] {
            let dir = TempDir::new().unwrap();
            let server = ServerConfig {
                secret_key_base: Some(blank.to_owned()),
                ..unset()
            };
            check_set(&server, &Env::new()).unwrap();
            assert_eq!(generate(&dir, &server)[SECRET_KEY].len(), 64);
        }
    }

    #[test]
    fn adding_the_second_key_keeps_the_first() {
        let dir = TempDir::new().unwrap();
        let first = "a".repeat(64);
        std::fs::write(
            dir.path().join(FILE_NAME),
            serde_json::json!({ "secret_key": first }).to_string(),
        )
        .unwrap();
        let env = generate(&dir, &unset());
        assert_eq!(env[SECRET_KEY], first);
        assert_eq!(saved(&dir)["secret_key"], first);
        assert_eq!(saved(&dir)["jwt_secret_key"], env[JWT_SECRET_KEY]);
    }

    #[test]
    fn refuses_a_missing_key() {
        let dir = TempDir::new().unwrap();
        let mut env = Env::new();
        let error = resolve(&unset(), &mut env, dir.path(), Missing::Refuse).unwrap_err();
        let message = error.to_string();
        let path = dir.path().join(FILE_NAME);
        assert!(message.contains(SECRET_KEY), "{message}");
        assert!(message.contains(&*path.to_string_lossy()), "{message}");
        assert!(env.is_empty());
        assert!(!path.exists());
    }

    #[test]
    fn leave_changes_nothing() {
        let dir = TempDir::new().unwrap();
        let mut env = Env::new();
        resolve(&unset(), &mut env, dir.path(), Missing::Leave).unwrap();
        assert!(env.is_empty());
        assert!(!dir.path().join(FILE_NAME).exists());
    }

    #[test]
    fn an_invalid_file_is_kept() {
        let short = "z".repeat(31);
        for content in [
            "not json".to_owned(),
            "{},".to_owned(),
            String::new(),
            serde_json::json!({ "secret_key": short }).to_string(),
        ] {
            let dir = TempDir::new().unwrap();
            let path = dir.path().join(FILE_NAME);
            std::fs::write(&path, &content).unwrap();
            let error =
                resolve(&unset(), &mut Env::new(), dir.path(), Missing::Generate).unwrap_err();
            assert!(matches!(error, SecretKeysError::Invalid { .. }), "{error}");
            assert!(!error.to_string().contains(&short));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
        }
    }

    #[test]
    fn processes_starting_together_agree_on_the_keys() {
        for _ in 0..20 {
            let dir = TempDir::new().unwrap();
            let start = std::sync::Barrier::new(4);
            let envs: Vec<Env> = std::thread::scope(|scope| {
                let runs: Vec<_> = (0..4)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            generate(&dir, &unset())
                        })
                    })
                    .collect();
                runs.into_iter().map(|run| run.join().unwrap()).collect()
            });
            for env in &envs {
                assert_eq!(env[SECRET_KEY], saved(&dir)["secret_key"]);
                assert_eq!(env[JWT_SECRET_KEY], saved(&dir)["jwt_secret_key"]);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new().unwrap();
        generate(&dir, &unset());
        let meta = std::fs::metadata(dir.path().join(FILE_NAME)).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn an_unwritable_folder_names_the_path() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("missing");
        let error = resolve(&unset(), &mut Env::new(), &root, Missing::Generate).unwrap_err();
        assert!(matches!(error, SecretKeysError::Write { .. }), "{error}");
        let path = root.join(FILE_NAME);
        assert!(error.to_string().contains(&*path.to_string_lossy()));
    }
}
