//! API keys: `"mydia_ak_"` + 32 alphanumerics, stored as an Argon2id PHC
//! string, as Elixir's `Mydia.Accounts.create_api_key/2` and
//! `Mydia.Accounts.ApiKey` (`Argon2.hash_pwd_salt/1`).

use argon2::{Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version};
use rand::Rng;
use rand::distr::Alphanumeric;

/// Every key starts with this.
pub const KEY_PREFIX: &str = "mydia_ak_";
/// Random characters after [`KEY_PREFIX`].
const RANDOM_LEN: usize = 32;
/// Characters of the random part shown in `key_prefix`.
const SHOWN_LEN: usize = 8;

/// `argon2_elixir` defaults: `m_cost` 16 (65536 KiB), `t_cost` 3,
/// parallelism 4, hashlen 32, argon2id. `(m KiB, t, p)`.
const PROD_PARAMS: (u32, u32, u32) = (65_536, 3, 4);
/// Elixir's `config/test.exs` (`t_cost: 1, m_cost: 8`, i.e. 256 KiB).
const FAST_PARAMS: (u32, u32, u32) = (256, 1, 4);

const PARAMS: (u32, u32, u32) = if cfg!(any(test, feature = "fast-hash")) {
    FAST_PARAMS
} else {
    PROD_PARAMS
};
const OUTPUT_LEN: usize = 32;

/// Generates a new key. Returns `(plain, key_prefix)`, where `key_prefix` is
/// `"mydia_ak_"` plus the first 8 random characters (17 characters in all).
pub fn generate() -> (String, String) {
    let random: String = rand::rng()
        .sample_iter(Alphanumeric)
        .take(RANDOM_LEN)
        .map(char::from)
        .collect();
    let plain = format!("{KEY_PREFIX}{random}");
    let prefix = plain[..KEY_PREFIX.len() + SHOWN_LEN].to_owned();
    (plain, prefix)
}

/// True for `^mydia_ak_[A-Za-z0-9]{32}$`, the only shape [`generate`] makes.
pub fn is_well_formed(key: &str) -> bool {
    key.strip_prefix(KEY_PREFIX).is_some_and(|rest| {
        rest.len() == RANDOM_LEN && rest.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

fn hasher() -> Argon2<'static> {
    let (m, t, p) = PARAMS;
    #[expect(
        clippy::expect_used,
        reason = "constant parameters, checked by the round-trip test"
    )]
    let params = Params::new(m, t, p, Some(OUTPUT_LEN)).expect("valid Argon2 parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Hashes `key` as an `$argon2id$v=19$...` PHC string with a random 16-byte salt.
pub fn hash(key: &str) -> String {
    #[expect(
        clippy::expect_used,
        reason = "fails only if the OS RNG fails, which is unrecoverable"
    )]
    hasher()
        .hash_password(key.as_bytes())
        .expect("Argon2 hashing with a fresh salt")
        .to_string()
}

/// Checks `key` against a stored Argon2 PHC string, using the parameters
/// recorded in that string. A malformed hash never verifies.
pub fn verify(key: &str, hash: &str) -> bool {
    hasher().verify_password(key.as_bytes(), hash).is_ok()
}

#[cfg(test)]
mod tests {
    use argon2::Params;

    use super::{FAST_PARAMS, OUTPUT_LEN, PROD_PARAMS, generate, is_well_formed};

    #[test]
    fn well_formed_keys() {
        assert!(is_well_formed(&generate().0));
        assert!(is_well_formed(&format!(
            "mydia_ak_{}",
            "aZ9".repeat(10) + "xy"
        )));
        for bad in [
            "",
            "mydia_ak_",
            "mydia_ak_nonsense",
            &format!("mydia_ak_{}", "a".repeat(31)),
            &format!("mydia_ak_{}", "a".repeat(33)),
            &format!("mydia_ak_{}-", "a".repeat(31)),
            &format!("MYDIA_AK_{}", "a".repeat(32)),
            &format!("mydia_ak_{}é", "a".repeat(30)),
        ] {
            assert!(!is_well_formed(bad), "{bad}");
        }
    }

    #[test]
    fn prod_argon2_params_are_elixir_defaults() {
        assert_eq!(PROD_PARAMS, (65_536, 3, 4));
        assert_eq!(OUTPUT_LEN, 32);
        let (m, t, p) = PROD_PARAMS;
        assert!(Params::new(m, t, p, Some(OUTPUT_LEN)).is_ok());
        let (m, t, p) = FAST_PARAMS;
        assert!(Params::new(m, t, p, Some(OUTPUT_LEN)).is_ok());
    }
}
