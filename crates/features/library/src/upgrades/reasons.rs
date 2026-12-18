//! Why an upgrade search runs and the backoff bucket each reason owns
//! (`Mydia.Upgrades.Reasons`).

use mydia_quality::UpgradeReason;

/// The resource granularity a reason's backoff bucket is namespaced by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReasonKind {
    Movie,
    Episode,
    Season,
}

impl ReasonKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ReasonKind::Movie => "movie",
            ReasonKind::Episode => "episode",
            ReasonKind::Season => "season",
        }
    }
}

/// `Reasons.encode/1`: reasons as Oban arg strings, quality first.
pub fn encode(reasons: &[UpgradeReason]) -> Vec<String> {
    order(reasons)
        .into_iter()
        .map(|reason| reason_str(reason).to_owned())
        .collect()
}

/// `Reasons.decode/1`: reasons read back from Oban args. Missing or
/// unrecognized reads as `[quality]`.
pub fn decode(values: Option<&serde_json::Value>) -> Vec<UpgradeReason> {
    let Some(values) = values.and_then(serde_json::Value::as_array) else {
        return vec![UpgradeReason::Quality];
    };
    let mut reasons: Vec<UpgradeReason> = Vec::new();
    for value in values {
        match value.as_str() {
            Some("quality") => reasons.push(UpgradeReason::Quality),
            Some("language") => reasons.push(UpgradeReason::Language),
            _ => {}
        }
    }
    let ordered = order(&reasons);
    if ordered.is_empty() {
        vec![UpgradeReason::Quality]
    } else {
        ordered
    }
}

/// The `SearchBackoff` resource type `reason` records against for `kind`
/// (`Reasons.bucket/2`).
pub const fn bucket(kind: ReasonKind, reason: UpgradeReason) -> &'static str {
    match (kind, reason) {
        (ReasonKind::Movie, UpgradeReason::Quality) => "movie_upgrade",
        (ReasonKind::Movie, UpgradeReason::Language) => "movie_language_upgrade",
        (ReasonKind::Episode, UpgradeReason::Quality) => "episode_upgrade",
        (ReasonKind::Episode, UpgradeReason::Language) => "episode_language_upgrade",
        (ReasonKind::Season, UpgradeReason::Quality) => "season_upgrade",
        (ReasonKind::Season, UpgradeReason::Language) => "season_language_upgrade",
    }
}

/// One bucket per reason, quality first (`Reasons.buckets/2`).
pub fn buckets(kind: ReasonKind, reasons: &[UpgradeReason]) -> Vec<&'static str> {
    order(reasons)
        .into_iter()
        .map(|reason| bucket(kind, reason))
        .collect()
}

/// `Reasons.order/1`: the fixed `[quality, language]` order, filtered to
/// the reasons present.
fn order(reasons: &[UpgradeReason]) -> Vec<UpgradeReason> {
    let mut out = Vec::new();
    if reasons.contains(&UpgradeReason::Quality) {
        out.push(UpgradeReason::Quality);
    }
    if reasons.contains(&UpgradeReason::Language) {
        out.push(UpgradeReason::Language);
    }
    out
}

pub const fn reason_str(reason: UpgradeReason) -> &'static str {
    match reason {
        UpgradeReason::Quality => "quality",
        UpgradeReason::Language => "language",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn encode_and_decode_keep_quality_first_and_default_to_quality() {
        assert_eq!(
            encode(&[UpgradeReason::Language, UpgradeReason::Quality]),
            vec!["quality".to_owned(), "language".to_owned()]
        );
        assert_eq!(
            decode(Some(&json!(["language", "quality", "bogus"]))),
            vec![UpgradeReason::Quality, UpgradeReason::Language]
        );
        assert_eq!(
            decode(Some(&json!(["language"]))),
            vec![UpgradeReason::Language]
        );
        assert_eq!(decode(None), vec![UpgradeReason::Quality]);
        assert_eq!(decode(Some(&json!([]))), vec![UpgradeReason::Quality]);
        assert_eq!(
            decode(Some(&json!("quality"))),
            vec![UpgradeReason::Quality]
        );
    }

    #[test]
    fn buckets_are_namespaced_per_kind_and_reason() {
        assert_eq!(
            bucket(ReasonKind::Movie, UpgradeReason::Quality),
            "movie_upgrade"
        );
        assert_eq!(
            bucket(ReasonKind::Movie, UpgradeReason::Language),
            "movie_language_upgrade"
        );
        assert_eq!(
            bucket(ReasonKind::Episode, UpgradeReason::Quality),
            "episode_upgrade"
        );
        assert_eq!(
            bucket(ReasonKind::Episode, UpgradeReason::Language),
            "episode_language_upgrade"
        );
        assert_eq!(
            bucket(ReasonKind::Season, UpgradeReason::Quality),
            "season_upgrade"
        );
        assert_eq!(
            bucket(ReasonKind::Season, UpgradeReason::Language),
            "season_language_upgrade"
        );
        assert_eq!(
            buckets(
                ReasonKind::Season,
                &[UpgradeReason::Language, UpgradeReason::Quality]
            ),
            vec!["season_upgrade", "season_language_upgrade"]
        );
        assert_eq!(
            buckets(ReasonKind::Movie, &[UpgradeReason::Language]),
            vec!["movie_language_upgrade"]
        );
    }
}
