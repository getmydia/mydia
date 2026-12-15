//! Password hashing: bcrypt `$2b$`, as Elixir's `Bcrypt.hash_pwd_salt/1`.

use crate::AccountsError;

/// Production cost, Elixir's `bcrypt_elixir` default (`log_rounds: 12`).
#[cfg(not(any(test, feature = "fast-hash")))]
const COST: u32 = 12;
/// Elixir's `config/test.exs` value (`log_rounds: 4`).
#[cfg(any(test, feature = "fast-hash"))]
const COST: u32 = 4;

/// A hash at the configured cost of a random string nobody knows, verified by
/// [`dummy_verify`] so an unknown user costs the same time as a known one.
#[cfg(not(any(test, feature = "fast-hash")))]
const DUMMY_HASH: &str = "$2b$12$bBPKkJDT35OHYK.wRk0Ip.wp9u51ufXwN0UZOtCYNsKXQHcN3EC46";
#[cfg(any(test, feature = "fast-hash"))]
const DUMMY_HASH: &str = "$2b$04$/7UzrAw3iP6XNMwGcAwHf.kI.4DAqqcq9z9LBb9uU3y8qzktO1xqu";

/// Hashes `password` as a `$2b$` bcrypt string.
pub fn hash(password: &str) -> Result<String, AccountsError> {
    bcrypt::hash(password, COST).map_err(|e| AccountsError::Hash(e.to_string()))
}

/// Checks `password` against a stored bcrypt hash (`$2a$`, `$2b$` or `$2y$`).
///
/// A missing or malformed hash never verifies. A missing hash still runs one
/// bcrypt verification, so callers need not call [`dummy_verify`] for it.
pub fn verify(password: &str, hash: Option<&str>) -> bool {
    if let Some(hash) = hash {
        bcrypt::verify(password, hash).unwrap_or(false)
    } else {
        dummy_verify();
        false
    }
}

/// Runs one bcrypt verification against a fixed hash and discards the result.
///
/// Call it when a login names no existing user, so the response takes as long
/// as a wrong password would. Elixir answers such logins without hashing; this
/// closes that timing gap on purpose.
pub fn dummy_verify() {
    let _ = std::hint::black_box(bcrypt::verify("mydia-dummy-password", DUMMY_HASH));
}
