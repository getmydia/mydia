//! The `ENABLE_PLAYER` switch as this slice reads it (`Mydia.Player.enabled?/0`).
//!
//! The player's switch lives in `streaming` (`player_switch`); library does not
//! depend on streaming, so it reads the same environment variable once, with
//! the same spellings: `false` or `0` turn the player off, unset or empty means
//! on. An invalid value logs an error and turns the player off, like the
//! server's switch.

use std::cell::Cell;
use std::sync::OnceLock;

static FROM_ENV: OnceLock<bool> = OnceLock::new();

thread_local! {
    static OVERRIDE: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Parses an `ENABLE_PLAYER` value: `true`/`1` on, `false`/`0` off, unset or
/// empty on.
pub fn parse(value: Option<&str>) -> Result<bool, String> {
    match value {
        None | Some("" | "true" | "1") => Ok(true),
        Some("false" | "0") => Ok(false),
        Some(other) => Err(format!(
            "ENABLE_PLAYER must be one of true, false, 1 or 0, got: {other:?}"
        )),
    }
}

/// Whether the player is on for this process.
pub fn enabled() -> bool {
    if let Some(forced) = OVERRIDE.with(Cell::get) {
        return forced;
    }
    *FROM_ENV.get_or_init(
        || match parse(std::env::var("ENABLE_PLAYER").ok().as_deref()) {
            Ok(on) => on,
            Err(message) => {
                tracing::error!("{message}; the player is off");
                false
            }
        },
    )
}

/// Forces [`enabled`] for the calling thread only (tests run a current-thread
/// runtime, so it covers their calls without touching other tests).
#[doc(hidden)]
pub fn set_for_test(on: bool) {
    OVERRIDE.with(|o| o.set(Some(on)));
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parse_matches_the_server_switch() {
        assert_eq!(parse(None), Ok(true));
        assert_eq!(parse(Some("")), Ok(true));
        assert_eq!(parse(Some("true")), Ok(true));
        assert_eq!(parse(Some("1")), Ok(true));
        assert_eq!(parse(Some("false")), Ok(false));
        assert_eq!(parse(Some("0")), Ok(false));
        assert!(parse(Some("off")).unwrap_err().contains("ENABLE_PLAYER"));
    }
}
