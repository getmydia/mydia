//! The authenticated caller and its role hierarchy.

use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use uuid::Uuid;

/// A user's role, ordered like Elixir's `@role_hierarchy`:
/// `guest < readonly < user < admin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Guest,
    Readonly,
    User,
    Admin,
}

impl Role {
    /// Parses the stored `users.role` string.
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "guest" => Some(Role::Guest),
            "readonly" => Some(Role::Readonly),
            "user" => Some(Role::User),
            "admin" => Some(Role::Admin),
            _ => None,
        }
    }

    /// The stored `users.role` string.
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Guest => "guest",
            Role::Readonly => "readonly",
            Role::User => "user",
            Role::Admin => "admin",
        }
    }
}

/// Content limits on a non-admin user. `None` means no limit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Restrictions {
    pub allowed_categories: Option<Vec<String>>,
    pub max_content_age: Option<i32>,
}

impl Restrictions {
    /// Builds restrictions; an empty category list means no category limit.
    pub fn new(allowed_categories: Option<Vec<String>>, max_content_age: Option<i32>) -> Self {
        Self {
            allowed_categories: allowed_categories.filter(|c| !c.is_empty()),
            max_content_age,
        }
    }

    pub fn is_unrestricted(&self) -> bool {
        self.allowed_categories.as_ref().is_none_or(Vec::is_empty) && self.max_content_age.is_none()
    }
}

/// How the caller authenticated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    Session,
    Bearer,
    ApiKey,
    CalendarFeed,
    /// A paired device's media token (`Mydia.RemoteAccess.MediaToken`),
    /// accepted only by the media extractors on stream and download routes.
    MediaToken,
    /// A stream link's signed token (`MydiaWeb.StreamLink`), accepted only
    /// by `GET /stream/{token}/{filename}`.
    StreamLink,
    /// The `LIBRARY_API_KEY` environment key on `/api/library/graphql`
    /// (`Mydia.LibraryApi.Principal`, source `:env`): an admin with no user
    /// behind it, so `user_id` is nil and activity it causes is recorded as
    /// actor `system`/`library_api_key`.
    LibraryEnvKey,
}

/// What a media token may be used for: its `permissions` claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaPermission {
    Stream,
    Download,
    Thumbnails,
}

impl MediaPermission {
    /// The value in the token's `permissions` claim.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stream => "stream",
            Self::Download => "download",
            Self::Thumbnails => "thumbnails",
        }
    }
}

/// The authenticated caller of a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub user_id: Uuid,
    pub role: Role,
    pub restrictions: Restrictions,
    /// The IANA zone the user's local days are counted in: their
    /// preference, else the instance zone (`TZ`), else UTC (see
    /// [`crate::time_zone::resolve`]). Accounts always sets it.
    pub time_zone: Option<String>,
    pub method: AuthMethod,
    /// The paired device making the request: the access token's
    /// `device_id` claim, or a media token's `sub`. `None` for a plain
    /// sign-in.
    pub device_id: Option<Uuid>,
}

impl Principal {
    /// Builds a principal without a device; admins are never restricted.
    pub fn new(
        user_id: Uuid,
        role: Role,
        restrictions: Restrictions,
        time_zone: Option<String>,
        method: AuthMethod,
    ) -> Self {
        let restrictions = if role == Role::Admin {
            Restrictions::default()
        } else {
            Restrictions::new(
                restrictions.allowed_categories,
                restrictions.max_content_age,
            )
        };
        Self {
            user_id,
            role,
            restrictions,
            time_zone,
            method,
            device_id: None,
        }
    }

    /// The same principal, acting through the paired device `device_id`.
    #[must_use]
    pub fn with_device(mut self, device_id: Option<Uuid>) -> Self {
        self.device_id = device_id;
        self
    }

    pub fn at_least(&self, role: Role) -> bool {
        self.role >= role
    }

    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }

    /// `user` or `admin`.
    pub fn can_edit_media(&self) -> bool {
        self.at_least(Role::User)
    }

    /// The calendar date at `now` in the principal's time zone; an unknown
    /// zone or none means UTC.
    pub fn today(&self, now: DateTime<Utc>) -> NaiveDate {
        match self.time_zone.as_deref().and_then(|z| z.parse::<Tz>().ok()) {
            Some(tz) => now.with_timezone(&tz).date_naive(),
            None => now.date_naive(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests may unwrap")]
    use super::*;
    use chrono::{NaiveDate, TimeZone, Utc};
    use uuid::Uuid;

    fn principal(role: Role, restrictions: Restrictions, tz: Option<&str>) -> Principal {
        Principal::new(
            Uuid::nil(),
            role,
            restrictions,
            tz.map(str::to_owned),
            AuthMethod::Session,
        )
    }

    #[test]
    fn role_order_matches_elixir_hierarchy() {
        assert!(Role::Guest < Role::Readonly);
        assert!(Role::Readonly < Role::User);
        assert!(Role::User < Role::Admin);
        assert_eq!(Role::parse("admin"), Some(Role::Admin));
        assert_eq!(Role::parse("readonly"), Some(Role::Readonly));
        assert_eq!(Role::parse("x"), None);
        for role in [Role::Guest, Role::Readonly, Role::User, Role::Admin] {
            assert_eq!(Role::parse(role.as_str()), Some(role));
        }
    }

    #[test]
    fn admin_principal_is_never_restricted() {
        let restricted = Restrictions::new(Some(vec!["movies".to_owned()]), Some(12));
        let admin = principal(Role::Admin, restricted.clone(), None);
        assert!(admin.restrictions.is_unrestricted());
        assert!(admin.is_admin() && admin.can_edit_media() && admin.at_least(Role::User));

        let user = principal(Role::User, restricted, None);
        assert!(!user.restrictions.is_unrestricted());
        assert!(!user.is_admin() && user.can_edit_media() && !user.at_least(Role::Admin));
        let readonly = principal(Role::Readonly, Restrictions::default(), None);
        assert!(!readonly.can_edit_media() && readonly.at_least(Role::Guest));
    }

    #[test]
    fn media_permissions_use_the_claim_strings() {
        assert_eq!(MediaPermission::Stream.as_str(), "stream");
        assert_eq!(MediaPermission::Download.as_str(), "download");
        assert_eq!(MediaPermission::Thumbnails.as_str(), "thumbnails");
        let p = principal(Role::User, Restrictions::default(), None);
        assert_eq!(p.device_id, None);
        let id = Uuid::from_u128(7);
        assert_eq!(p.with_device(Some(id)).device_id, Some(id));
    }

    #[test]
    fn empty_category_list_means_unrestricted() {
        assert!(Restrictions::new(Some(vec![]), None).is_unrestricted());
        assert_eq!(
            Restrictions::new(Some(vec![]), None).allowed_categories,
            None
        );
    }

    #[test]
    fn today_uses_the_principal_time_zone() {
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 3, 0, 0).unwrap();
        let ny = principal(
            Role::User,
            Restrictions::default(),
            Some("America/New_York"),
        );
        assert_eq!(
            ny.today(now),
            NaiveDate::from_ymd_opt(2025, 12, 31).unwrap()
        );
        let jan1 = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        assert_eq!(
            principal(Role::User, Restrictions::default(), None).today(now),
            jan1
        );
        let bogus = principal(Role::User, Restrictions::default(), Some("Mars/Base"));
        assert_eq!(bogus.today(now), jan1);
    }
}
