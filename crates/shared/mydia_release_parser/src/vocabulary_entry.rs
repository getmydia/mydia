use crate::candidate::Label;

#[derive(Debug, Clone, PartialEq)]
pub struct VocabularyEntry {
    pub label: Label,
    pub aliases: Vec<String>,
    pub canonical: String,
    pub confidence: f64,
    pub title_zone_bonus: f64,
    pub metadata_zone_bonus: f64,
    pub uppercase_only: bool,
}
