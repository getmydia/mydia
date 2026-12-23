//! Instance-wide custom daisyUI themes: import, list, get, rename, delete and
//! export. Ports `Mydia.Accounts.{CustomTheme,CustomThemes}` and
//! `Mydia.Accounts.Themes.{Color,Import}`.

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use mydia_db::types::{DbUuid, JsonMap};
use regex::Regex;
use sea_orm::{
    ActiveModelTrait as _, ActiveValue::Set, ColumnTrait as _, ConnectionTrait, DbErr,
    EntityTrait as _, IntoActiveModel as _, PaginatorTrait as _, QueryFilter as _, QueryOrder as _,
};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::entities::{custom_themes, user_preferences};
use crate::{Accounts, AccountsError};

/// How many custom themes an instance may hold (`CustomThemes.max_themes/0`).
pub const MAX_CUSTOM_THEMES: u64 = 50;

/// `Themes.builtin/0`, as `(id, scheme)` in picker order.
const BUILTIN_THEMES: &[(&str, &str)] = &[
    ("mydia-light", "light"),
    ("nord", "light"),
    ("emerald", "light"),
    ("zinc-light", "light"),
    ("mydia-dark", "dark"),
    ("mydia-oled", "dark"),
    ("dim", "dark"),
    ("dracula", "dark"),
    ("night", "dark"),
    ("sunset", "dark"),
    ("frappe", "dark"),
    ("macchiato", "dark"),
    ("mocha", "dark"),
    ("zinc-dark", "dark"),
];

/// `Themes.all/0` as `(id, scheme)`: the built-ins, then the imported custom
/// themes (`custom-<slug>`).
pub(crate) async fn theme_choices<C: ConnectionTrait>(
    conn: &C,
) -> Result<Vec<(String, String)>, DbErr> {
    let mut themes: Vec<(String, String)> = BUILTIN_THEMES
        .iter()
        .map(|(id, scheme)| ((*id).to_owned(), (*scheme).to_owned()))
        .collect();
    for model in custom_themes::Entity::find().all(conn).await? {
        let theme = CustomTheme::from_model(model);
        let id = theme.theme_id();
        themes.push((id, theme.scheme));
    }
    Ok(themes)
}

const MAX_BYTES: usize = 64 * 1024;
const MAX_SLUG_CHARS: usize = 40;

const COLOR_NAMES: &[&str] = &[
    "base-100",
    "base-200",
    "base-300",
    "base-content",
    "primary",
    "primary-content",
    "secondary",
    "secondary-content",
    "accent",
    "accent-content",
    "neutral",
    "neutral-content",
    "info",
    "info-content",
    "success",
    "success-content",
    "warning",
    "warning-content",
    "error",
    "error-content",
];

const OTHER_NAMES: &[&str] = &[
    "radius-selector",
    "radius-field",
    "radius-box",
    "size-selector",
    "size-field",
    "border",
    "depth",
    "noise",
];

const DEFAULTS: &[(&str, &str)] = &[
    ("--radius-selector", "0.5rem"),
    ("--radius-field", "0.25rem"),
    ("--radius-box", "0.5rem"),
    ("--size-selector", "0.25rem"),
    ("--size-field", "0.25rem"),
    ("--border", "1px"),
    ("--depth", "1"),
    ("--noise", "0"),
];

/// The 28 theme variable names, in canonical order (`Import.variables/0`).
pub fn theme_variables() -> Vec<String> {
    let required = COLOR_NAMES.iter().map(|n| format!("--color-{n}"));
    required
        .chain(OTHER_NAMES.iter().map(|n| format!("--{n}")))
        .collect()
}

fn is_variable(name: &str) -> bool {
    let colors: Vec<String> = COLOR_NAMES.iter().map(|n| format!("--color-{n}")).collect();
    colors.iter().any(|c| c == name) || OTHER_NAMES.iter().any(|n| format!("--{n}") == name)
}

/// A stored custom theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomTheme {
    pub id: Uuid,
    pub slug: String,
    pub label: String,
    pub scheme: String,
    pub variables: Map<String, Value>,
    pub base: String,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl CustomTheme {
    /// The theme id stored in user preferences (`CustomTheme.theme_id/1`).
    pub fn theme_id(&self) -> String {
        format!("custom-{}", self.slug)
    }

    /// The theme's CSS declarations (`Layouts.custom_theme_declarations/2`):
    /// canonical order, validated values only. `None` when the theme must not
    /// reach a page's stylesheet.
    pub fn declarations(&self) -> Option<String> {
        validate_slug(&self.slug).ok()?;
        let css = declarations(&self.scheme, &self.variables);
        (!css.contains('<')).then_some(css)
    }

    fn from_model(model: custom_themes::Model) -> Self {
        let variables = match model.variables {
            JsonMap(Value::Object(map)) => map,
            _ => Map::new(),
        };
        Self {
            id: model.id.0,
            slug: model.slug,
            label: model.label,
            scheme: model.scheme,
            variables,
            base: model.base,
            inserted_at: model.inserted_at.get(),
            updated_at: model.updated_at.get(),
        }
    }
}

/// `color-scheme:dark;--name:value;...`.
pub(crate) fn declarations(scheme: &str, variables: &Map<String, Value>) -> String {
    let mut css = match scheme {
        "light" | "dark" => format!("color-scheme:{scheme};"),
        _ => String::new(),
    };
    for name in theme_variables() {
        if let Some(Value::String(value)) = variables.get(&name)
            && valid_value(&name, value)
        {
            css.push_str(&name);
            css.push(':');
            css.push_str(value);
            css.push(';');
        }
    }
    css
}

/// A parsed theme block (`Import.parse/1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTheme {
    pub label: String,
    pub slug: String,
    pub scheme: String,
    pub variables: Map<String, Value>,
    pub base: String,
    pub ignored: Vec<String>,
}

fn regex(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

/// `Color.to_hex/1`: `#rrggbb` (lowercase), or `None` when not understood.
pub fn color_to_hex(value: &str) -> Option<String> {
    let value = value.trim().to_lowercase();
    if let Some(hex) = value.strip_prefix('#') {
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let chars: Vec<char> = hex.chars().collect();
        return match chars.len() {
            3 | 4 => Some(format!(
                "#{}{}{}{}{}{}",
                chars[0], chars[0], chars[1], chars[1], chars[2], chars[2]
            )),
            6 => Some(format!("#{hex}")),
            8 => Some(format!("#{}", &hex[..6])),
            _ => None,
        };
    }
    let re = regex(r"^([a-z]+)\(([^()]*)\)$")?;
    let caps = re.captures(&value)?;
    let fun = caps.get(1)?.as_str();
    let args = caps.get(2)?.as_str();
    let (syntax, mut parts) = components(args)?;
    let alpha = if parts.len() == 4 {
        Some(parts.pop()?)
    } else {
        None
    };
    if let Some(alpha) = alpha {
        check_alpha(&alpha)?;
    }
    convert_function(fun, syntax, &parts)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Syntax {
    Legacy,
    Modern,
}

fn components(args: &str) -> Option<(Syntax, Vec<String>)> {
    if args.contains(',') {
        let parts: Vec<String> = args.split(',').map(|p| p.trim().to_owned()).collect();
        let ok = (parts.len() == 3 || parts.len() == 4)
            && parts
                .iter()
                .all(|p| !p.is_empty() && !p.chars().any(char::is_whitespace) && !p.contains('/'));
        return ok.then_some((Syntax::Legacy, parts));
    }
    let mut split = args.split('/');
    let main = split.next()?;
    let alpha = split.next();
    if split.next().is_some() {
        return None;
    }
    let mut parts: Vec<String> = main.split_whitespace().map(str::to_owned).collect();
    if parts.len() != 3 {
        return None;
    }
    if let Some(alpha) = alpha {
        let alpha = alpha.trim();
        if alpha.is_empty() {
            return None;
        }
        parts.push(alpha.to_owned());
    }
    Some((Syntax::Modern, parts))
}

fn check_alpha(token: &str) -> Option<()> {
    let ok = if let Some(p) = token.strip_suffix('%') {
        number(p).is_some()
    } else {
        number(token).is_some()
    };
    ok.then_some(())
}

fn convert_function(fun: &str, syntax: Syntax, parts: &[String]) -> Option<String> {
    match fun {
        "oklch" if syntax == Syntax::Modern => {
            let l = lightness(&parts[0])?;
            let c = chroma(&parts[1])?;
            let h = number_unit(&parts[2], Some("deg"))?;
            let rad = h.to_radians();
            Some(oklab_to_hex(l, c * rad.cos(), c * rad.sin()))
        }
        "oklab" if syntax == Syntax::Modern => {
            let l = lightness(&parts[0])?;
            let a = chroma(&parts[1])?;
            let b = chroma(&parts[2])?;
            Some(oklab_to_hex(l, a, b))
        }
        "rgb" | "rgba" => {
            let r = rgb_channel(&parts[0])?;
            let g = rgb_channel(&parts[1])?;
            let b = rgb_channel(&parts[2])?;
            Some(to_hex_string(&[r, g, b]))
        }
        "hsl" | "hsla" => {
            let h = number_unit(&parts[0], Some("deg"))?;
            let s = hsl_component(syntax, &parts[1])?;
            let l = hsl_component(syntax, &parts[2])?;
            Some(to_hex_string(&hsl_to_rgb(h, s, l)))
        }
        _ => None,
    }
}

#[expect(
    clippy::many_single_char_names,
    reason = "the OKLab transform formulas use the standard l,a,b names"
)]
fn oklab_to_hex(l: f64, a: f64, b: f64) -> String {
    let l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b;
    let m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b;
    let s_ = l - 0.089_484_177_5 * a - 1.291_485_548_0 * b;
    let lc = l_ * l_ * l_;
    let mc = m_ * m_ * m_;
    let sc = s_ * s_ * s_;
    let r = 4.076_741_662_1 * lc - 3.307_711_591_3 * mc + 0.230_969_929_2 * sc;
    let g = -1.268_438_004_6 * lc + 2.609_757_401_1 * mc - 0.341_319_396_5 * sc;
    let bl = -0.004_196_086_3 * lc - 0.703_418_614_7 * mc + 1.707_614_701_0 * sc;
    to_hex_string(&[gamma(r), gamma(g), gamma(bl)])
}

fn gamma(x: f64) -> f64 {
    if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn clamp01(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}

#[expect(
    clippy::many_single_char_names,
    reason = "the HSL conversion uses the standard h,s,l and r,g,b names"
)]
fn hsl_to_rgb(h: f64, s: f64, l: f64) -> [f64; 3] {
    let h = h - 360.0 * (h / 360.0).floor();
    let s = s.max(0.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = if h < 60.0 {
        (c, x, 0.0)
    } else if h < 120.0 {
        (x, c, 0.0)
    } else if h < 180.0 {
        (0.0, c, x)
    } else if h < 240.0 {
        (0.0, x, c)
    } else if h < 300.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [r + m, g + m, b + m]
}

fn to_hex_string(channels: &[f64; 3]) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("#");
    for c in channels {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamp01 keeps the value in 0..=1, so the rounded value fits 0..=255"
        )]
        let v = (clamp01(*c) * 255.0).round() as u32;
        let _ = write!(out, "{v:02x}");
    }
    out
}

fn lightness(token: &str) -> Option<f64> {
    if token.ends_with('%') {
        percent(token)
    } else {
        number(token)
    }
}

fn chroma(token: &str) -> Option<f64> {
    if token.ends_with('%') {
        percent(token).map(|p| p * 0.4)
    } else {
        number(token)
    }
}

fn hsl_component(syntax: Syntax, token: &str) -> Option<f64> {
    match syntax {
        Syntax::Legacy => percent(token),
        Syntax::Modern => {
            if token.ends_with('%') {
                percent(token)
            } else {
                number(token).map(|n| n / 100.0)
            }
        }
    }
}

fn rgb_channel(token: &str) -> Option<f64> {
    if token.ends_with('%') {
        percent(token)
    } else {
        number(token).map(|n| n / 255.0)
    }
}

fn percent(token: &str) -> Option<f64> {
    if token.ends_with('%') {
        number(token.trim_end_matches('%')).map(|n| n / 100.0)
    } else {
        None
    }
}

fn number(token: &str) -> Option<f64> {
    number_unit(token, None)
}

fn number_unit(token: &str, unit: Option<&str>) -> Option<f64> {
    let token = match unit {
        Some(unit) => token.trim_end_matches(unit),
        None => token,
    };
    let token = token.trim_start_matches('+');
    let token = if let Some(rest) = token.strip_prefix(".") {
        format!("0.{rest}")
    } else if let Some(rest) = token.strip_prefix("-.") {
        format!("-0.{rest}")
    } else {
        token.to_owned()
    };
    let re = regex(r"\A-?\d{1,7}(\.\d+)?\z")?;
    if !re.is_match(&token) {
        return None;
    }
    let n: f64 = token.parse().ok()?;
    (n.abs() <= 1_000_000.0).then_some(n)
}

fn is_valid_color_value(value: &str) -> bool {
    let (Some(re), Some(hex)) = (
        regex(r"\A(oklch|oklab|rgba?|hsla?)\(\s*[0-9.%deg ,/+-]+\)\z"),
        regex(r"\A#([0-9a-f]{3}|[0-9a-f]{4}|[0-9a-f]{6}|[0-9a-f]{8})\z"),
    ) else {
        return false;
    };
    let value_lower = value.to_lowercase();
    (re.is_match(&value_lower) || hex.is_match(&value_lower)) && color_to_hex(value).is_some()
}

/// Whether `value` is allowed for the variable `name` (`Import.valid_value?/2`).
pub fn valid_value(name: &str, value: &str) -> bool {
    if name.starts_with("--color-") {
        if !name.ends_with('\n') && is_variable(name) && !value.ends_with('\n') {
            return is_valid_color_value(value);
        }
        return false;
    }
    let length = || regex(r"\A(0|\d*\.?\d+(rem|px))\z").is_some_and(|re| re.is_match(value));
    let border = || regex(r"\A\d*\.?\d+(px|rem)\z").is_some_and(|re| re.is_match(value));
    let flag = || regex(r"\A[01]\z").is_some_and(|re| re.is_match(value));
    is_variable(name)
        && match name {
            "--radius-selector" | "--radius-field" | "--radius-box" | "--size-selector"
            | "--size-field" => length(),
            "--border" => border(),
            "--depth" | "--noise" => flag(),
            _ => false,
        }
}

fn unquote_value(value: &str) -> String {
    value
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim()
        .to_owned()
}

fn truncate(text: &str) -> String {
    if text.chars().count() > 60 {
        let short: String = text.chars().take(60).collect();
        format!("{short}...")
    } else {
        text.to_owned()
    }
}

fn selector_name(selector: &str) -> Option<String> {
    let attr = regex(r#"\[data-theme=["']?([^"'\]]+)["']?\]"#)?;
    if let Some(c) = attr.captures(selector) {
        return c.get(1).map(|m| m.as_str().to_owned());
    }
    let value = regex(r#"value=["']?([^"'\]\s)]+)["']?"#)?;
    value
        .captures(selector)
        .and_then(|c| c.get(1).map(|m| m.as_str().to_owned()))
}

fn slugify(label: &str) -> String {
    let slug_re = regex(r"[^a-z0-9]+");
    let Some(slug_re) = slug_re else {
        return String::new();
    };
    let lower = label.to_lowercase();
    let slug = slug_re.replace_all(&lower, "-");
    let slug = slug.trim_matches('-');
    let slug: String = slug.chars().take(MAX_SLUG_CHARS).collect();
    slug.trim_matches('-').to_owned()
}

/// The theme name in the block's selector, if any, and the declarations
/// between its braces.
fn split_theme_block(css: &str) -> Result<(Option<String>, String), Vec<String>> {
    if css.len() > MAX_BYTES {
        return Err(vec![format!(
            "The theme is larger than {} KB.",
            MAX_BYTES / 1024
        )]);
    }
    let Some(comment) = regex(r"(?s)/\*.*?\*/") else {
        return Err(vec!["internal".to_owned()]);
    };
    let stripped = comment.replace_all(css, "");
    match stripped.find('{') {
        None => Ok((None, stripped.to_string())),
        Some(open) => {
            let selector_part = &stripped[..open];
            let rest = &stripped[open + 1..];
            let Some(close) = rest.rfind('}') else {
                return Err(vec![
                    "The theme block has an opening brace but no closing brace.".to_owned(),
                ]);
            };
            Ok((selector_name(selector_part), rest[..close].to_owned()))
        }
    }
}

struct Declarations {
    name: Option<String>,
    scheme: String,
    variables: Map<String, Value>,
    ignored: Vec<String>,
    errors: Vec<String>,
}

fn parse_declarations(body: &str) -> Declarations {
    let key_re = regex(r"^[a-z0-9-]+$");
    let mut name: Option<String> = None;
    let mut scheme = String::from("light");
    let mut variables = Map::new();
    let mut ignored = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for part in body.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let Some((key, value)) = part.split_once(':') else {
            errors.push(format!(
                "Not a `key: value` declaration: {:?}.",
                truncate(part)
            ));
            continue;
        };
        let key = key.trim().to_lowercase();
        if !key_re.as_ref().is_some_and(|re| re.is_match(&key)) {
            errors.push(format!(
                "Not a `key: value` declaration: {:?}.",
                truncate(part)
            ));
            continue;
        }
        let value = value.trim();
        match key.as_str() {
            "name" => name = Some(unquote_value(value)),
            "color-scheme" => {
                let normalized = unquote_value(value).to_lowercase();
                if normalized == "light" || normalized == "dark" {
                    scheme = normalized;
                } else {
                    errors.push(format!(
                        "color-scheme must be `light` or `dark`, got {:?}.",
                        truncate(value)
                    ));
                }
            }
            "default" | "prefersdark" | "themecontroller" => {}
            _ if is_variable(&key) => {
                if valid_value(&key, value) {
                    variables.insert(key, Value::String(value.to_owned()));
                } else {
                    errors.push(format!(
                        "{key} has an unsupported value: {:?}.",
                        truncate(value)
                    ));
                }
            }
            _ => ignored.push(key),
        }
    }
    Declarations {
        name,
        scheme,
        variables,
        ignored,
        errors,
    }
}

/// `Import.parse/1`: parses a daisyUI theme block into validated variables.
pub fn parse_theme(css: &str) -> Result<ParsedTheme, Vec<String>> {
    let (selector, body) = split_theme_block(css)?;
    let Declarations {
        name,
        scheme,
        variables,
        ignored,
        mut errors,
    } = parse_declarations(&body);

    let label = selector.or_else(|| name.clone());
    let slug = label.as_deref().map(slugify).unwrap_or_default();
    if label.is_none() {
        errors.push("The theme needs a `name`.".to_owned());
    } else if slug.is_empty() {
        errors.push("The theme `name` needs at least one letter or digit.".to_owned());
    }
    let required: Vec<String> = COLOR_NAMES.iter().map(|n| format!("--color-{n}")).collect();
    let missing: Vec<String> = required
        .iter()
        .filter(|name| !variables.contains_key(name.as_str()))
        .filter(|name| !errors.iter().any(|e| e.starts_with(&format!("{name} "))))
        .cloned()
        .collect();
    if !missing.is_empty() {
        errors.push(format!("Missing required colors: {}.", missing.join(", ")));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let label = label.unwrap_or_default();
    let mut merged = Map::new();
    for (k, v) in DEFAULTS {
        merged.insert((*k).to_owned(), Value::String((*v).to_owned()));
    }
    merged.extend(variables);
    let base = merged
        .get("--color-base-100")
        .and_then(Value::as_str)
        .and_then(color_to_hex)
        .ok_or_else(|| vec!["Could not parse --color-base-100.".to_owned()])?;
    Ok(ParsedTheme {
        label,
        slug,
        scheme,
        variables: merged,
        base,
        ignored,
    })
}

/// `CustomThemes.export/1`: the daisyUI `@plugin` block for `theme`.
pub fn export_theme(theme: &CustomTheme) -> String {
    use std::fmt::Write as _;
    let name = theme.label.replace('"', "'");
    let mut out = String::from("@plugin \"daisyui/theme\" {\n");
    let _ = writeln!(out, "  name: \"{name}\";");
    out.push_str("  default: false;\n  prefersdark: false;\n");
    let _ = writeln!(out, "  color-scheme: {};", theme.scheme);
    for var in theme_variables() {
        if let Some(Value::String(value)) = theme.variables.get(&var) {
            let _ = writeln!(out, "  {var}: {value};");
        }
    }
    out.push_str("}\n");
    out
}

fn validate_slug(slug: &str) -> Result<(), AccountsError> {
    if slug.is_empty() {
        return Err(AccountsError::invalid("slug", "can't be blank"));
    }
    let re = regex(r"^[a-z0-9]+(-[a-z0-9]+)*$");
    if !re.is_some_and(|re| re.is_match(slug)) {
        return Err(AccountsError::invalid("slug", "is invalid"));
    }
    let len = slug.chars().count();
    if len > MAX_SLUG_CHARS {
        return Err(AccountsError::invalid(
            "slug",
            format!("should be at most {MAX_SLUG_CHARS} character(s)"),
        ));
    }
    Ok(())
}

fn validate_label(label: &str) -> Result<(), AccountsError> {
    if label.is_empty() {
        return Err(AccountsError::invalid("label", "can't be blank"));
    }
    if label.chars().count() > 60 {
        return Err(AccountsError::invalid(
            "label",
            "should be at most 60 character(s)",
        ));
    }
    if label
        .chars()
        .any(|c| matches!(c, ';' | '{' | '}' | '\\') || (c as u32) < 0x20 || c == '\u{7f}')
    {
        return Err(AccountsError::invalid(
            "label",
            "can't contain ; { } \\ or control characters",
        ));
    }
    Ok(())
}

fn validate_scheme(scheme: &str) -> Result<(), AccountsError> {
    if scheme == "light" || scheme == "dark" {
        Ok(())
    } else {
        Err(AccountsError::invalid("scheme", "is invalid"))
    }
}

fn validate_base(base: &str) -> Result<(), AccountsError> {
    let re = regex(r"^#[0-9a-f]{6}$");
    if re.is_some_and(|re| re.is_match(base)) {
        Ok(())
    } else {
        Err(AccountsError::invalid("base", "is invalid"))
    }
}

fn unique_violation(err: AccountsError) -> AccountsError {
    if let AccountsError::Db(mydia_db::DbError::Query(db_err)) = &err
        && let Some(sea_orm::SqlErr::UniqueConstraintViolation(message)) = db_err.sql_err()
        && message.contains("slug")
    {
        return AccountsError::invalid("slug", "has already been taken");
    }
    err
}

impl Accounts {
    /// All custom themes ordered by label, then slug.
    pub async fn list_custom_themes(&self) -> Result<Vec<CustomTheme>, AccountsError> {
        let rows = custom_themes::Entity::find()
            .order_by_asc(custom_themes::Column::Label)
            .order_by_asc(custom_themes::Column::Slug)
            .all(self.db.conn())
            .await?;
        Ok(rows.into_iter().map(CustomTheme::from_model).collect())
    }

    /// Users per selected theme id (`selection_counts/0`), from one read of
    /// every preference row; the same theme in both slots counts once.
    pub async fn theme_selection_counts(&self) -> Result<HashMap<String, u64>, AccountsError> {
        let rows = user_preferences::Entity::find().all(self.db.conn()).await?;
        let mut counts = HashMap::new();
        for preferences in rows.iter().filter_map(|row| row.preferences.as_ref()) {
            let picked: BTreeSet<&str> = ["light_theme", "dark_theme"]
                .iter()
                .filter_map(|slot| preferences.0.get(*slot).and_then(Value::as_str))
                .collect();
            for theme in picked {
                *counts.entry(theme.to_owned()).or_default() += 1;
            }
        }
        Ok(counts)
    }

    /// One custom theme by slug.
    pub async fn custom_theme_by_slug(
        &self,
        slug: &str,
    ) -> Result<Option<CustomTheme>, AccountsError> {
        Ok(custom_themes::Entity::find()
            .filter(custom_themes::Column::Slug.eq(slug))
            .one(self.db.conn())
            .await?
            .map(CustomTheme::from_model))
    }

    /// Parses and stores a theme; `replace` overwrites an existing slug.
    pub async fn import_custom_theme(
        &self,
        css: &str,
        replace: bool,
    ) -> Result<CustomTheme, AccountsError> {
        let parsed =
            parse_theme(css).map_err(|errors| AccountsError::invalid("css", errors.join(" ")))?;
        validate_slug(&parsed.slug)?;
        validate_label(&parsed.label)?;
        validate_scheme(&parsed.scheme)?;
        validate_base(&parsed.base)?;
        let existing = custom_themes::Entity::find()
            .filter(custom_themes::Column::Slug.eq(parsed.slug.as_str()))
            .one(self.db.conn())
            .await?;
        if existing.is_some() && !replace {
            return Err(AccountsError::Conflict(
                "A theme with this name already exists".to_owned(),
            ));
        }
        if existing.is_none()
            && custom_themes::Entity::find().count(self.db.conn()).await? >= MAX_CUSTOM_THEMES
        {
            return Err(AccountsError::invalid(
                "",
                format!(
                    "This server already has {MAX_CUSTOM_THEMES} custom themes, the most it can hold. \
                     Delete one, or replace an existing theme by importing one with the same name."
                ),
            ));
        }
        let now = self.now();
        let variables = JsonMap(Value::Object(parsed.variables));
        let result = match existing {
            None => {
                let model = custom_themes::ActiveModel {
                    id: Set(DbUuid(Uuid::new_v4())),
                    slug: Set(parsed.slug),
                    label: Set(parsed.label),
                    scheme: Set(parsed.scheme),
                    variables: Set(variables),
                    base: Set(parsed.base),
                    inserted_at: Set(now),
                    updated_at: Set(now),
                };
                model.insert(self.db.conn()).await
            }
            Some(model) => {
                let mut active = model.into_active_model();
                active.label = Set(parsed.label);
                active.scheme = Set(parsed.scheme);
                active.variables = Set(variables);
                active.base = Set(parsed.base);
                active.updated_at = Set(now);
                active.update(self.db.conn()).await
            }
        };
        result
            .map(CustomTheme::from_model)
            .map_err(|err| unique_violation(AccountsError::from(err)))
    }

    /// Renames a theme, keeping its slug.
    pub async fn rename_custom_theme(
        &self,
        id: Uuid,
        label: &str,
    ) -> Result<CustomTheme, AccountsError> {
        validate_label(label)?;
        let model = custom_themes::Entity::find_by_id(DbUuid(id))
            .one(self.db.conn())
            .await?
            .ok_or(AccountsError::NotFound)?;
        let mut active = model.into_active_model();
        active.label = Set(label.to_owned());
        active.updated_at = Set(self.now());
        active
            .update(self.db.conn())
            .await
            .map(CustomTheme::from_model)
            .map_err(AccountsError::from)
    }

    /// Deletes a theme.
    pub async fn delete_custom_theme(&self, id: Uuid) -> Result<(), AccountsError> {
        let result = custom_themes::Entity::delete_by_id(DbUuid(id))
            .exec(self.db.conn())
            .await?;
        if result.rows_affected == 0 {
            return Err(AccountsError::NotFound);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_match_elixir() {
        assert_eq!(color_to_hex("#FFF").as_deref(), Some("#ffffff"));
        assert_eq!(color_to_hex("#11223344").as_deref(), Some("#112233"));
        assert_eq!(color_to_hex("oklch(100% 0 0)").as_deref(), Some("#ffffff"));
        assert_eq!(color_to_hex("oklch(0% 0 0)").as_deref(), Some("#000000"));
        assert_eq!(
            color_to_hex("oklch(62.8% 0.2577 29.23)").as_deref(),
            Some("#ff0000")
        );
        assert_eq!(color_to_hex("rgb(59 130 246)").as_deref(), Some("#3b82f6"));
        assert_eq!(color_to_hex("hsl(0 100% 50%)").as_deref(), Some("#ff0000"));
        for bad in [
            "blue",
            "oklch(1e200 0 0)",
            "rgb(255 0 0 0 0)",
            "rgb(255, 0, 0 / 0.5)",
            "oklch(0.5, 0.1, 240)",
        ] {
            assert_eq!(color_to_hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn import_requires_valid_schemes_and_value() {
        assert!(valid_value("--color-primary", "#abc"));
        assert!(!valid_value("--color-primary", "red"));
        assert!(valid_value("--depth", "1"));
        assert!(!valid_value("--depth", "1\n"));
        assert!(!valid_value("--border", "0"));
    }
}
