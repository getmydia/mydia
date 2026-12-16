//! The `SessionProfiles` hook: what the player's web page needs about the
//! signed-in user, including the locale resolution of `Mydia.Locale`.

use async_trait::async_trait;
use mydia_http::auth::{SessionProfile, SessionProfiles};
use serde_json::Value;
use uuid::Uuid;

use crate::LOCALES;
use crate::authn::AccountsAuthenticator;

#[async_trait]
impl SessionProfiles for AccountsAuthenticator {
    async fn profile(
        &self,
        user_id: Uuid,
        accept_language: Option<&str>,
    ) -> Result<Option<SessionProfile>, String> {
        let Some(user) = self
            .accounts()
            .get_user(user_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let preferences = self
            .accounts()
            .preferences(user_id)
            .await
            .map_err(|e| e.to_string())?;
        let preference = preferences
            .get("interface_language")
            .and_then(Value::as_str);
        Ok(Some(SessionProfile {
            username: user.username,
            locale: resolve_locale(preference, accept_language, &self.default_locale()),
        }))
    }

    fn issue_session_token(&self, user_id: Uuid) -> String {
        self.issue_session(user_id)
    }
}

/// `Mydia.Locale.resolve/4`: the user's preference, then the browser's
/// `Accept-Language`, then the instance default, then `en`. A code nobody
/// translated is skipped at every step.
pub(crate) fn resolve_locale(
    preference: Option<&str>,
    accept_language: Option<&str>,
    instance_default: &str,
) -> String {
    let available = |code: &str| LOCALES.contains(&code);
    if let Some(p) = preference.filter(|p| available(p)) {
        return p.to_owned();
    }
    if let Some(browser) = accept_language.and_then(|h| browser_locale(h, available)) {
        return browser;
    }
    if available(instance_default) {
        return instance_default.to_owned();
    }
    "en".to_owned()
}

/// The first `Accept-Language` tag, by descending q, that names an available
/// locale. `pt-br` tries `pt_BR` then `pt`; `q=0` is dropped.
fn browser_locale(header: &str, available: impl Fn(&str) -> bool) -> Option<String> {
    let mut tags: Vec<(&str, f64)> = header
        .split(',')
        .filter_map(|entry| {
            let mut parts = entry.split(';').map(str::trim);
            let tag = parts.next()?;
            let q = parts
                .find_map(|p| p.strip_prefix("q="))
                .map_or(1.0, |v| v.parse::<f64>().unwrap_or(0.0));
            (q > 0.0 && valid_tag(tag)).then_some((tag, q))
        })
        .collect();
    // Stable: equal q keeps header order.
    tags.sort_by(|a, b| b.1.total_cmp(&a.1));
    tags.into_iter().find_map(|(tag, _)| {
        let mut subtags = tag.split(['-', '_']);
        let lang = subtags.next()?.to_ascii_lowercase();
        let exact = std::iter::once(lang.clone())
            .chain(subtags.map(normalize_subtag))
            .collect::<Vec<_>>()
            .join("_");
        [exact, lang].into_iter().find(|c| available(c))
    })
}

/// `\A[A-Za-z]{2,3}([-_][A-Za-z0-9]{1,8})*\z`.
fn valid_tag(tag: &str) -> bool {
    let mut parts = tag.split(['-', '_']);
    let lang_ok = parts
        .next()
        .is_some_and(|l| (2..=3).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphabetic()));
    lang_ok
        && parts.all(|p| (1..=8).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn normalize_subtag(sub: &str) -> String {
    match sub.len() {
        2 => sub.to_ascii_uppercase(),
        4 => {
            let (first, rest) = sub.split_at(1);
            format!(
                "{}{}",
                first.to_ascii_uppercase(),
                rest.to_ascii_lowercase()
            )
        }
        _ => sub.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::resolve_locale;

    #[test]
    fn preference_then_browser_then_default() {
        assert_eq!(resolve_locale(Some("es"), Some("pt-BR"), "en"), "es");
        assert_eq!(
            resolve_locale(Some("auto"), Some("pt-br,en;q=0.5"), "en"),
            "pt_BR"
        );
        assert_eq!(resolve_locale(None, Some("fr, es;q=0.4"), "sr"), "es");
        assert_eq!(resolve_locale(None, Some("fr"), "sr"), "sr");
        assert_eq!(resolve_locale(None, None, "zz"), "en");
        assert_eq!(resolve_locale(None, Some("es;q=0, de"), "en"), "en");
        assert_eq!(resolve_locale(None, Some("pt"), "en"), "en");
    }
}
