use crate::MediaType;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExternalIds {
    pub tmdb: Option<i64>,
    pub tvdb: Option<i64>,
    pub imdb: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetContext {
    pub media_type: MediaType,
    pub title: String,
    pub year: Option<i32>,
    pub alt_titles: Vec<String>,
    pub known_seasons: Vec<i32>,
    pub external_ids: ExternalIds,
}

impl TargetContext {
    pub fn new(media_type: MediaType, title: impl Into<String>) -> Self {
        Self {
            media_type,
            title: title.into(),
            year: None,
            alt_titles: Vec::new(),
            known_seasons: Vec::new(),
            external_ids: ExternalIds::default(),
        }
    }

    pub fn alt_titles(
        title: &str,
        original_title: Option<&str>,
        metadata_alt_titles: &[String],
    ) -> Vec<String> {
        let mut titles: Vec<String> = Vec::new();
        for candidate in original_title
            .into_iter()
            .map(ToString::to_string)
            .chain(metadata_alt_titles.iter().cloned())
        {
            if candidate.is_empty() || candidate == title {
                continue;
            }
            if !titles.contains(&candidate) {
                titles.push(candidate);
            }
        }
        titles
    }
}
