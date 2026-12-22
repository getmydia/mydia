//! User-facing reasons recorded in `import_candidates.queue_error`
//! (`Mydia.ImportCandidates.QueueErrors`).

use serde_json::Value;

use super::ingest::PromotionError;

/// `QueueErrors.message/1`: the group-level reason.
pub(crate) fn message(reason: &PromotionError) -> String {
    match reason {
        PromotionError::NoMatch => "No provider match to import from.".to_owned(),
        PromotionError::ConflictingProviders => "Files in this folder match different titles.".to_owned(),
        PromotionError::LocalShow => "Local shows are created directly, not imported.".to_owned(),
        PromotionError::EmptyGroup => "No files left to import.".to_owned(),
        PromotionError::DuplicatePath { .. } => "A file at this path is already in the library.".to_owned(),
        PromotionError::UnresolvedEpisode => {
            "Couldn't tell which episode this file is. Check that its name has a season and episode number."
                .to_owned()
        }
        PromotionError::Implausible => {
            "This file's episode number is far past the show's known episodes, so it wasn't created. Check the file name."
                .to_owned()
        }
        PromotionError::IncompatibleMediaType { .. } => {
            "This file's type doesn't match the matched title (movie or show).".to_owned()
        }
        PromotionError::MixedGroup => "Files in this group belong to different folders.".to_owned(),
        PromotionError::InvalidProviderId(_) | PromotionError::InvalidMatchResult(_) => {
            "The match is missing a usable provider ID. Re-match this group.".to_owned()
        }
        PromotionError::MetadataFetchFailed { .. } => {
            "The matched title no longer exists at the provider. Re-match this group.".to_owned()
        }
        PromotionError::NoFileImported(_) => "No file in this group could be imported.".to_owned(),
        PromotionError::WriteFailed(details) => {
            let text = format!("This file can't be added to the library: {details}");
            text.chars().take(200).collect()
        }
        PromotionError::Storage(message) => {
            format!("Could not delete: {message}.")
        }
        other => format!("This file can't be added to the library: {other}"),
    }
}

/// `QueueErrors.file_message/2`: the reason written to one candidate's row,
/// naming the episode coordinate for unresolved/implausible episodes.
pub(crate) fn file_message(reason: &PromotionError, parsed_info: Option<&str>) -> String {
    if matches!(
        reason,
        PromotionError::Implausible | PromotionError::UnresolvedEpisode
    ) {
        let info: Value = parsed_info
            .and_then(|raw| serde_json::from_str(raw).ok())
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
        let season = info.get("season").and_then(Value::as_i64);
        let episodes: Vec<i64> = info
            .get("episodes")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_i64).collect())
            .unwrap_or_default();
        let episodes_ok = !episodes.is_empty();
        match (season, episodes_ok) {
            (Some(season), true) => {
                let label = format!(
                    "S{}E{}{}",
                    pad(season),
                    pad(episodes[0]),
                    if episodes.len() > 1 {
                        format!("-E{}", pad(episodes[episodes.len() - 1]))
                    } else {
                        String::new()
                    }
                );
                if matches!(reason, PromotionError::Implausible) {
                    if season == 0 {
                        format!(
                            "{label} isn't in this show's specials yet. If the metadata provider lists it, refresh the show and accept again."
                        )
                    } else {
                        format!(
                            "{label} is far past this show's known episodes, so it wasn't created. Check the season and episode."
                        )
                    }
                } else {
                    format!("{label} isn't in this show's episode list.")
                }
            }
            (Some(season), false) => format!(
                "S{} has no episode number. Set it on this row.",
                pad(season)
            ),
            (None, true) => "No season number. Set it on this row.".to_owned(),
            (None, false) => "No season and episode number. Set them on this row.".to_owned(),
        }
    } else {
        message(reason)
    }
}

fn pad(n: i64) -> String {
    format!("{n:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_messages_name_the_coordinate() {
        let info = r#"{"season":1,"episodes":[2,3]}"#;
        assert_eq!(
            file_message(&PromotionError::UnresolvedEpisode, Some(info)),
            "S01E02-E03 isn't in this show's episode list."
        );
        assert_eq!(
            file_message(&PromotionError::UnresolvedEpisode, Some(r#"{"season":2}"#)),
            "S02 has no episode number. Set it on this row."
        );
        assert_eq!(
            file_message(&PromotionError::UnresolvedEpisode, None),
            "No season and episode number. Set them on this row."
        );
        assert_eq!(
            message(&PromotionError::LocalShow),
            "Local shows are created directly, not imported."
        );
    }
}
