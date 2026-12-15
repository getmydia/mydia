//! Password hashing: bcrypt `$2b$`, as Elixir's `Bcrypt.hash_pwd_salt/1`.

use crate::AccountsError;

/// Production cost, Elixir's `bcrypt_elixir` default (`log_rounds: 12`).
const PROD_COST: u32 = 12;
/// Elixir's `config/test.exs` value (`log_rounds: 4`).
const FAST_COST: u32 = 4;

/// Hashes of a random string nobody knows, at each cost, verified by
/// [`dummy_verify`] so an unknown user costs the same time as a known one.
const PROD_DUMMY_HASH: &str = "$2b$12$bBPKkJDT35OHYK.wRk0Ip.wp9u51ufXwN0UZOtCYNsKXQHcN3EC46";
const FAST_DUMMY_HASH: &str = "$2b$04$/7UzrAw3iP6XNMwGcAwHf.kI.4DAqqcq9z9LBb9uU3y8qzktO1xqu";

/// Whether to use Elixir's test parameters (see the module docs of `crypto`).
const FAST: bool = cfg!(any(test, feature = "fast-hash"));
const COST: u32 = if FAST { FAST_COST } else { PROD_COST };
const DUMMY_HASH: &str = if FAST {
    FAST_DUMMY_HASH
} else {
    PROD_DUMMY_HASH
};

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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]

    use super::{FAST_COST, FAST_DUMMY_HASH, PROD_COST, PROD_DUMMY_HASH};

    #[test]
    fn prod_dummy_hash_is_a_cost_12_2b_hash() {
        assert_eq!(PROD_COST, 12);
        assert!(PROD_DUMMY_HASH.starts_with("$2b$12$"));
        let parts: bcrypt::HashParts = PROD_DUMMY_HASH.parse().unwrap();
        assert_eq!(parts.get_cost(), PROD_COST);
    }

    #[test]
    fn fast_dummy_hash_is_a_cost_4_2b_hash() {
        assert!(FAST_DUMMY_HASH.starts_with("$2b$04$"));
        let parts: bcrypt::HashParts = FAST_DUMMY_HASH.parse().unwrap();
        assert_eq!(parts.get_cost(), FAST_COST);
    }
}
