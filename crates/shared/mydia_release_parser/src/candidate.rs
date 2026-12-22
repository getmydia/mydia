#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Label {
    TitleCandidate,
    Year,
    Resolution,
    Source,
    Codec,
    Audio,
    Hdr,
    Language,
    StreamingService,
    ReleaseGroup,
    EpisodeMarker,
    SeasonMarker,
    Container,
    Proper,
    Repack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Title,
    Metadata,
    Anywhere,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub label: Label,
    pub value: Option<String>,
    pub confidence: f64,
    pub zone: Option<Zone>,
}

impl Candidate {
    pub fn new(label: Label, confidence: f64, zone: Option<Zone>, value: Option<String>) -> Self {
        Self {
            label,
            value,
            confidence,
            zone,
        }
    }
}
