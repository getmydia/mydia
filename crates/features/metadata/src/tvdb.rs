//! TVDB answers in TMDB's shape (`transform_tvdb_to_tmdb_format/4` and the
//! TVDB search parser), so [`MediaMetadata::from_api`](crate::MediaMetadata)
//! reads both providers.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::language;
use crate::options::SeasonOrder;
use crate::types::{
    MediaKind, Provider, SearchResult, int, list, object, season_label, select_translation, str_at,
    string, tvdb_artwork_type, wrap,
};

/// TVDB's lowercase ISO 3166-1 alpha-3 country to alpha-2, for the
/// countries the certification preference and common libraries need.
const COUNTRY_ALPHA2: &[(&str, &str)] = &[
    ("usa", "US"),
    ("gbr", "GB"),
    ("can", "CA"),
    ("aus", "AU"),
    ("nzl", "NZ"),
    ("irl", "IE"),
    ("deu", "DE"),
    ("fra", "FR"),
    ("esp", "ES"),
    ("ita", "IT"),
    ("nld", "NL"),
    ("bra", "BR"),
    ("jpn", "JP"),
    ("kor", "KR"),
];

/// The id `remoteIds` lists for `source` (`TheMovieDB.com`, `IMDB`).
pub(crate) fn remote_id(data: &Value, source: &str) -> Option<String> {
    list(data.get("remoteIds")).into_iter().find_map(|r| {
        (str_at(r, "sourceName") == Some(source))
            .then(|| str_at(r, "id"))
            .flatten()
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
    })
}

/// A TVDB `/search` hit (`parse_tvdb_search_result/1`): English title and
/// overview preferred over the native ones.
pub(crate) fn search_result(data: &Value) -> SearchResult {
    let id = data
        .get("tvdb_id")
        .filter(|v| !v.is_null())
        .or_else(|| data.get("id"));
    let first_air = str_at(data, "first_air_time");
    let year = match data.get("year") {
        Some(Value::String(y)) => leading_int(y).or_else(|| first_air.and_then(leading_year)),
        Some(Value::Number(n)) => n.as_i64().and_then(|y| i32::try_from(y).ok()),
        _ => first_air.and_then(leading_year),
    };
    let title = data
        .get("translations")
        .and_then(|t| string(t, "eng"))
        .or_else(|| string(data, "name"));
    let overview = data
        .get("overviews")
        .and_then(|o| string(o, "eng"))
        .or_else(|| string(data, "overview"));
    SearchResult {
        provider_id: crate::types::id_string(id),
        provider: Provider::Tvdb,
        media_type: MediaKind::TvShow,
        title: title.clone(),
        name: title,
        original_title: string(data, "name"),
        original_name: None,
        year,
        release_date: None,
        first_air_date: first_air.map(str::to_owned),
        poster_path: string(data, "image_url"),
        backdrop_path: None,
        id: id.and_then(Value::as_i64),
        imdb_id: None,
        overview,
        popularity: None,
        vote_average: None,
        vote_count: None,
        original_language: None,
        content_rating: None,
        genre_ids: Vec::new(),
        origin_country: Vec::new(),
    }
}

/// `Integer.parse/1`: the leading integer of a string.
fn leading_int(s: &str) -> Option<i32> {
    let s = s.trim_start();
    let end = s
        .char_indices()
        .take_while(|(i, c)| c.is_ascii_digit() || (*i == 0 && (*c == '-' || *c == '+')))
        .map(|(i, c)| i + c.len_utf8())
        .last()?;
    s[..end].parse().ok()
}

fn leading_year(date: &str) -> Option<i32> {
    leading_int(date.split('-').next()?)
}

/// `extract_tvdb_year/1`: `year`, else the year of `firstAired`.
fn series_year(data: &Value) -> Option<i32> {
    match data.get("year") {
        Some(Value::String(y)) => leading_int(y),
        _ => str_at(data, "firstAired").and_then(leading_year),
    }
}

/// `transform_tvdb_seasons/2`: the seasons of one ordering, by number.
pub fn seasons(raw: Option<&Value>, order: SeasonOrder) -> Vec<Value> {
    let mut picked: Vec<&Value> = list(raw)
        .into_iter()
        .filter(|s| s.get("type").and_then(|t| str_at(t, "type")) == Some(order.tvdb_type()))
        .collect();
    picked.sort_by_key(|s| int(s, "number"));
    picked
        .into_iter()
        .map(|s| {
            let number = int(s, "number");
            json!({
                "id": s.get("id"),
                "season_number": number,
                "name": string(s, "name").unwrap_or_else(|| season_label(number)),
                "overview": s.get("overview"),
                "poster_path": s.get("image").filter(|v| v.is_string()),
                "air_date": null,
                "episode_count": s.get("episodeCount").filter(|v| !v.is_null()).cloned().unwrap_or(json!(0)),
                "tvdb_season_id": s.get("id"),
            })
        })
        .collect()
}

/// `available_orderings/1`: season count per ordering TVDB offers.
pub fn available_orderings(raw: &[Value]) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for s in raw {
        if let Some(t) = s.get("type").and_then(|t| str_at(t, "type")) {
            *out.entry(t.to_owned()).or_insert(0) += 1;
        }
    }
    out
}

/// `transform_tvdb_to_tmdb_format/4`.
pub(crate) fn transform_series(data: &Value, language: &str, order: SeasonOrder) -> Value {
    if !data.is_object() {
        return data.clone();
    }
    let seasons = seasons(data.get("seasons"), order);
    let translations = data.get("translations").cloned().unwrap_or(json!({}));
    let preferred = language::tvdb_preferred(language, str_at(data, "originalLanguage"));
    let name = select_translation(translations.get("nameTranslations"), "name", &preferred)
        .or_else(|| string(data, "name"));
    let overview = select_translation(
        translations.get("overviewTranslations"),
        "overview",
        &preferred,
    )
    .or_else(|| string(data, "overview"));
    let status = data.get("status").and_then(|s| string(s, "name"));
    object(vec![
        ("id", data.get("id").cloned().unwrap_or(Value::Null)),
        ("name", json!(name)),
        (
            "original_name",
            json!(string(data, "originalName").or_else(|| string(data, "name"))),
        ),
        ("overview", json!(overview)),
        (
            "first_air_date",
            data.get("firstAired").cloned().unwrap_or(Value::Null),
        ),
        (
            "last_air_date",
            data.get("lastAired").cloned().unwrap_or(Value::Null),
        ),
        ("status", json!(status)),
        (
            "content_ratings",
            content_ratings(data.get("contentRatings")),
        ),
        (
            "poster_path",
            data.get("image")
                .filter(|v| v.is_string())
                .cloned()
                .unwrap_or(Value::Null),
        ),
        (
            "backdrop_path",
            json!(artwork(data.get("artworks"), "background")),
        ),
        (
            "genres",
            Value::Array(
                list(data.get("genres"))
                    .into_iter()
                    .map(|g| json!({"id": g.get("id"), "name": g.get("name")}))
                    .collect(),
            ),
        ),
        ("credits", json!({"cast": cast(data.get("characters"))})),
        (
            "popularity",
            data.get("score").cloned().unwrap_or(Value::Null),
        ),
        ("vote_average", Value::Null),
        ("number_of_seasons", json!(seasons.len())),
        (
            "number_of_episodes",
            json!(wrap(data.get("episodes")).len()),
        ),
        (
            "in_production",
            json!(status.as_deref() == Some("Continuing")),
        ),
        ("seasons", Value::Array(seasons)),
        ("year", json!(series_year(data))),
        (
            "origin_country",
            origin_country(data.get("originalCountry")),
        ),
        (
            "original_language",
            data.get("originalLanguage").cloned().unwrap_or(Value::Null),
        ),
        (
            "external_ids",
            json!({
                "tmdb_id": remote_id(data, "TheMovieDB.com"),
                "imdb_id": remote_id(data, "IMDB"),
            }),
        ),
        (
            "alternative_titles",
            alternative_titles(data, &translations, name.as_deref()),
        ),
    ])
}

fn content_ratings(ratings: Option<&Value>) -> Value {
    let Some(Value::Array(ratings)) = ratings else {
        return json!({"results": []});
    };
    let results: Vec<Value> = ratings
        .iter()
        .filter_map(|r| {
            let name = str_at(r, "name")?;
            let country = r.get("country").and_then(Value::as_str);
            let code = country.map(|c| {
                COUNTRY_ALPHA2
                    .iter()
                    .find(|(three, _)| *three == c)
                    .map_or_else(|| c.to_uppercase(), |(_, two)| (*two).to_owned())
            });
            Some(json!({"iso_3166_1": code, "rating": name}))
        })
        .collect();
    json!({ "results": results })
}

fn origin_country(value: Option<&Value>) -> Value {
    match value {
        Some(Value::String(c)) => json!([c]),
        Some(Value::Array(c)) => Value::Array(c.clone()),
        _ => json!([]),
    }
}

/// The first artwork of `kind` (`background`, `poster`, `banner`).
fn artwork(artworks: Option<&Value>, kind: &str) -> Option<String> {
    let found = list(artworks)
        .into_iter()
        .find(|a| tvdb_artwork_type(a.get("type")).as_deref() == Some(kind))?;
    string(found, "image").or_else(|| string(found, "url"))
}

/// TVDB's actors, in TMDB's credits shape.
fn cast(characters: Option<&Value>) -> Vec<Value> {
    let mut actors: Vec<&Value> = list(characters)
        .into_iter()
        .filter(|c| str_at(c, "peopleType") == Some("Actor") && str_at(c, "personName").is_some())
        .collect();
    // Elixir sorts by `sort`, with a missing one last.
    actors.sort_by_key(|c| int(c, "sort").map_or((1, 0), |s| (0, s)));
    actors
        .into_iter()
        .enumerate()
        .map(|(index, c)| {
            json!({
                "name": c.get("personName"),
                "character": c.get("name"),
                "order": index,
                "profile_path": c.get("personImgURL").filter(|v| !v.is_null()).or_else(|| c.get("image")),
            })
        })
        .collect()
}

/// Aliases and localized names, a trailing `(19xx|20xx)` dropped, without
/// the primary title, deduplicated.
fn alternative_titles(data: &Value, translations: &Value, name: Option<&str>) -> Value {
    let names = wrap(data.get("aliases"))
        .into_iter()
        .chain(wrap(translations.get("nameTranslations")))
        .filter_map(|a| str_at(a, "name"));
    let mut titles: Vec<String> = Vec::new();
    for n in names {
        let stripped = strip_year_suffix(n);
        if stripped.trim().is_empty() || Some(stripped.as_str()) == name {
            continue;
        }
        if !titles.contains(&stripped) {
            titles.push(stripped);
        }
    }
    json!({ "titles": titles.into_iter().map(|t| json!({"title": t})).collect::<Vec<_>>() })
}

/// Drops `~r/\s*\((19|20)\d{2}\)\s*$/`.
fn strip_year_suffix(name: &str) -> String {
    let trimmed = name.trim_end();
    // On bytes: the six last ones may start inside a character.
    if let Some((head, [b'(', digits @ .., b')'])) = trimmed.as_bytes().split_last_chunk::<6>()
        && digits.iter().all(u8::is_ascii_digit)
        && (digits.starts_with(b"19") || digits.starts_with(b"20"))
    {
        return trimmed[..head.len()].trim_end().to_owned();
    }
    name.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::year_of;

    #[test]
    fn year_suffix() {
        assert_eq!(strip_year_suffix("Name (2012)"), "Name");
        assert_eq!(strip_year_suffix("Name (2012)  "), "Name");
        assert_eq!(strip_year_suffix("Name (1850)"), "Name (1850)");
        assert_eq!(strip_year_suffix("Name"), "Name");
        assert_eq!(strip_year_suffix("नाम (2012)"), "नाम");
        // The last six bytes start inside a character.
        assert_eq!(strip_year_suffix("नाम (नाम)"), "नाम (नाम)");
        assert_eq!(strip_year_suffix("名)"), "名)");
    }

    #[test]
    fn leading_ints() {
        assert_eq!(leading_int("2012abc"), Some(2012));
        assert_eq!(leading_int("x"), None);
    }

    #[test]
    fn year_of_dates() {
        assert_eq!(year_of("2008-01-20"), Some(2008));
    }
}
