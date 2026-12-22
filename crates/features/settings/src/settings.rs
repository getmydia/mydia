//! Settings the `settings` slice owns.

use mydia_config::{SettingDef, SettingKind};

/// Interface languages Elixir ships: `priv/gettext/<code>/LC_MESSAGES/*.po`
/// at commit 870a9ecb0 (`Mydia.Locale.available?/1`), `en` first.
pub const LOCALES: &[&str] = &["en", "es", "pt_BR", "sr", "cnr"];

/// `ui.default_locale`: the interface language for requests whose user and
/// browser name no translated locale (`Mydia.Config.Schema.Ui`, default
/// `"en"`; `DEFAULT_UI_LANGUAGE`).
pub const DEFAULT_LOCALE: SettingDef = SettingDef::new(
    "ui.default_locale",
    "ui",
    "Interface language",
    SettingKind::Select(LOCALES),
)
.env(&["DEFAULT_UI_LANGUAGE"])
.default("en");

/// The slice's setting definitions.
pub fn defs() -> Vec<SettingDef> {
    vec![DEFAULT_LOCALE]
}
