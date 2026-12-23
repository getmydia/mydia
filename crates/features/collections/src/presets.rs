//! The preset catalogs: one-click smart collections (Elixir
//! `Mydia.Collections.Presets`) and ready-made sidebar sections
//! (`Mydia.Collections.SectionPresets`). Pure data.

use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

/// A catalog entry (`%Preset{}`).
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq)]
pub struct Preset {
    pub key: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub icon: &'static str,
    pub group: &'static str,
    #[schema(value_type = Object)]
    pub rules: Value,
}

/// `Presets.groups/0`.
pub const GROUPS: &[&str] = &["Decades", "Genres", "Highlights", "Series", "Language"];

fn decade(key: &'static str, name: &'static str, description: &'static str, from: i64) -> Preset {
    Preset {
        key,
        name,
        description,
        icon: "hero-film",
        group: "Decades",
        rules: json!({
            "match_type": "all",
            "conditions": [{"field": "year", "operator": "between", "value": [from, from + 9]}],
            "sort": {"field": "year", "direction": "desc"},
        }),
    }
}

fn genre(
    key: &'static str,
    name: &'static str,
    description: &'static str,
    icon: &'static str,
    genres: &[&str],
) -> Preset {
    Preset {
        key,
        name,
        description,
        icon,
        group: "Genres",
        rules: json!({
            "match_type": "all",
            "conditions": [{"field": "metadata.genres", "operator": "contains_any", "value": genres}],
            "sort": {"field": "year", "direction": "desc"},
        }),
    }
}

fn series(
    key: &'static str,
    name: &'static str,
    description: &'static str,
    status: &str,
) -> Preset {
    Preset {
        key,
        name,
        description,
        icon: "hero-tv",
        group: "Series",
        rules: json!({
            "match_type": "all",
            "conditions": [
                {"field": "type", "operator": "eq", "value": "tv_show"},
                {"field": "metadata.status", "operator": "eq", "value": status},
            ],
            "sort": {"field": "title", "direction": "asc"},
        }),
    }
}

/// `Presets.list/0`, in display order.
#[expect(clippy::too_many_lines, reason = "the catalog is data")]
pub fn list() -> Vec<Preset> {
    vec![
        decade(
            "decade_1980s",
            "1980s",
            "Everything released between 1980 and 1989.",
            1980,
        ),
        decade(
            "decade_1990s",
            "1990s",
            "Everything released between 1990 and 1999.",
            1990,
        ),
        decade(
            "decade_2000s",
            "2000s",
            "Everything released between 2000 and 2009.",
            2000,
        ),
        decade(
            "decade_2010s",
            "2010s",
            "Everything released between 2010 and 2019.",
            2010,
        ),
        decade(
            "decade_2020s",
            "2020s",
            "Everything released between 2020 and 2029.",
            2020,
        ),
        genre(
            "genre_action",
            "Action",
            "Action titles from across your library.",
            "hero-bolt",
            &["Action", "Action & Adventure"],
        ),
        genre(
            "genre_comedy",
            "Comedy",
            "Comedies from across your library.",
            "hero-face-smile",
            &["Comedy"],
        ),
        genre(
            "genre_horror",
            "Horror",
            "Horror titles from across your library.",
            "hero-fire",
            &["Horror"],
        ),
        genre(
            "genre_science_fiction",
            "Science Fiction",
            "Science fiction and fantasy from across your library.",
            "hero-rocket-launch",
            &["Science Fiction", "Sci-Fi & Fantasy"],
        ),
        genre(
            "genre_documentary",
            "Documentary",
            "Documentaries from across your library.",
            "hero-book-open",
            &["Documentary"],
        ),
        genre(
            "genre_animation",
            "Animation",
            "Animated titles from across your library.",
            "hero-sparkles",
            &["Animation"],
        ),
        Preset {
            key: "highly_rated",
            name: "Highly Rated",
            description: "Rated 8.0 or better.",
            icon: "hero-star",
            group: "Highlights",
            rules: json!({
                "match_type": "all",
                "conditions": [{"field": "metadata.vote_average", "operator": "gte", "value": 8.0}],
                "sort": {"field": "rating", "direction": "desc"},
            }),
        },
        Preset {
            key: "recently_added",
            name: "Recently Added",
            description: "Added to your library in the last 30 days.",
            icon: "hero-sparkles",
            group: "Highlights",
            rules: json!({
                "match_type": "all",
                "conditions": [{"field": "inserted_at", "operator": "within_last", "value": 30}],
                "sort": {"field": "added_date", "direction": "desc"},
            }),
        },
        series(
            "ongoing_series",
            "Ongoing Series",
            "Series that are still releasing new episodes.",
            "Returning Series",
        ),
        series(
            "completed_series",
            "Completed Series",
            "Series that have finished their run.",
            "Ended",
        ),
        Preset {
            key: "foreign_language",
            name: "Foreign Language",
            description: "Titles whose original language is not English.",
            icon: "hero-globe-alt",
            group: "Language",
            rules: json!({
                "match_type": "all",
                "conditions": [{"field": "metadata.original_language", "operator": "not_in", "value": ["en"]}],
                "sort": {"field": "year", "direction": "desc"},
            }),
        },
    ]
}

/// `Presets.get/1`.
pub fn get(key: &str) -> Option<Preset> {
    list().into_iter().find(|p| p.key == key)
}

/// A ready-made sidebar section (`SectionPresets`).
#[derive(Debug, Clone, Serialize, ToSchema, PartialEq)]
pub struct SectionPreset {
    pub key: &'static str,
    pub name: &'static str,
    pub icon: &'static str,
    pub description: &'static str,
    #[schema(value_type = Object)]
    pub rules: Value,
    pub exclusive: bool,
}

/// `SectionPresets.all/0`, in display order.
pub fn sections() -> Vec<SectionPreset> {
    vec![
        SectionPreset {
            key: "anime",
            name: "Anime",
            icon: "hero-bolt",
            description: "Japanese animation, movies and series, out of Movies and TV.",
            rules: json!({"conditions": [
                {"field": "category", "operator": "in", "value": ["anime_movie", "anime_series"]}
            ]}),
            exclusive: true,
        },
        SectionPreset {
            key: "cartoons",
            name: "Cartoons",
            icon: "hero-face-smile",
            description: "Western animation, movies and series, out of Movies and TV.",
            rules: json!({"conditions": [
                {"field": "category", "operator": "in", "value": ["cartoon_movie", "cartoon_series"]}
            ]}),
            exclusive: true,
        },
        SectionPreset {
            key: "documentaries",
            name: "Documentaries",
            icon: "hero-globe-alt",
            description: "Anything tagged with the Documentary genre. Stays in Movies and TV.",
            rules: json!({"conditions": [
                {"field": "metadata.genres", "operator": "contains", "value": "Documentary"}
            ]}),
            exclusive: false,
        },
    ]
}

/// `SectionPresets.get/1`.
pub fn section(key: &str) -> Option<SectionPreset> {
    sections().into_iter().find(|p| p.key == key)
}
