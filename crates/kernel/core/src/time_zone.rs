//! The zone a user's local days are counted in (Elixir `Mydia.TimeDisplay`):
//! the user's `time_zone` preference when it names a known zone, otherwise
//! the instance zone from the `TZ` variable, otherwise UTC.

use chrono_tz::Tz;

/// The zone when `TZ` is unset or unusable.
pub const UTC: &str = "Etc/UTC";

/// `TimeDisplay.parse_time_zone/1`: trims, drops leading `:` (glibc's
/// `TZ=:Europe/Rome`), and needs a zone the tz database knows. POSIX rule
/// strings are not zone names and fail.
pub fn parse(value: &str) -> Option<String> {
    let zone = value.trim().trim_start_matches(':');
    (!zone.is_empty() && zone.parse::<Tz>().is_ok()).then(|| zone.to_owned())
}

/// `TimeDisplay.instance_time_zone/0` over the value of `TZ`: the zone it
/// names, or [`UTC`].
pub fn instance(tz_env: Option<&str>) -> String {
    tz_env.and_then(parse).unwrap_or_else(|| UTC.to_owned())
}

/// `TimeDisplay.resolve/3`: the preference when it parses, otherwise
/// `instance`.
pub fn resolve(preference: Option<&str>, instance: &str) -> String {
    preference
        .and_then(parse)
        .unwrap_or_else(|| instance.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing_matches_time_display() {
        assert_eq!(parse(" :Europe/Lisbon ").as_deref(), Some("Europe/Lisbon"));
        assert_eq!(parse("UTC").as_deref(), Some("UTC"));
        assert_eq!(parse(""), None);
        assert_eq!(parse("EST5EDT,M3.2.0,M11.1.0"), None);
        assert_eq!(parse("Mars/Base"), None);
    }

    #[test]
    fn preference_then_instance_then_utc() {
        assert_eq!(instance(Some("America/New_York")), "America/New_York");
        assert_eq!(instance(Some(":Europe/Rome")), "Europe/Rome");
        assert_eq!(instance(Some("Mars/Base")), UTC);
        assert_eq!(instance(None), UTC);
        assert_eq!(
            resolve(Some("Asia/Tokyo"), "America/New_York"),
            "Asia/Tokyo"
        );
        assert_eq!(
            resolve(Some("Mars/Base"), "America/New_York"),
            "America/New_York"
        );
        assert_eq!(resolve(None, UTC), UTC);
    }
}
