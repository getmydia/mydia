//! `Mydia.Subtitles.Sidecars`: adopts subtitle files sitting beside a media
//! file and reaps subtitle rows whose file has disappeared.

use std::collections::HashSet;
use std::path::Path;

use mydia_db::types::{DbUuid, UtcSeconds};
use mydia_library::hooks::{SidecarReconcileFile, SidecarTally};
use sea_orm::{ActiveModelTrait as _, ColumnTrait as _, EntityTrait as _, QueryFilter as _, Set};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use crate::Subtitles;
use crate::entities::subtitles;
use crate::format::detect;

/// Language and flags read out of a sidecar filename (`Sidecars.parse_filename/2`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFilename {
    pub language: String,
    pub forced: bool,
    pub hearing_impaired: bool,
}

/// `Sidecars.parse_filename/2`: `basename` is the sidecar's filename,
/// `media_basename` the video's filename without its extension.
pub fn parse_filename(basename: &str, media_basename: &str) -> ParsedFilename {
    let root = Path::new(basename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(basename)
        .to_lowercase();
    let prefix = media_basename.to_lowercase();
    let rest = root.strip_prefix(&prefix).unwrap_or(&root);
    let tags: Vec<&str> = rest.split('.').filter(|tag| !tag.is_empty()).collect();
    ParsedFilename {
        language: tags
            .iter()
            .find_map(|tag| language_code(tag))
            .unwrap_or("und")
            .to_owned(),
        forced: tags.contains(&"forced"),
        hearing_impaired: tags.iter().any(|tag| *tag == "sdh" || *tag == "cc"),
    }
}

/// `Sidecars`' `@languages`: ISO 639-1/639-2 codes and English names mapped to
/// the 639-1 code the rest of the system uses.
fn language_code(tag: &str) -> Option<&'static str> {
    Some(match tag {
        "en" | "eng" | "english" => "en",
        "es" | "spa" | "esp" | "spanish" => "es",
        "fr" | "fra" | "fre" | "french" => "fr",
        "de" | "deu" | "ger" | "german" => "de",
        "it" | "ita" | "italian" => "it",
        "pt" | "por" | "portuguese" => "pt",
        "nl" | "nld" | "dut" | "dutch" => "nl",
        "sv" | "swe" | "swedish" => "sv",
        "da" | "dan" | "danish" => "da",
        "no" | "nor" | "norwegian" => "no",
        "fi" | "fin" | "finnish" => "fi",
        "pl" | "pol" | "polish" => "pl",
        "ru" | "rus" | "russian" => "ru",
        "ja" | "jpn" | "japanese" => "ja",
        "ko" | "kor" | "korean" => "ko",
        "zh" | "chi" | "zho" | "chinese" => "zh",
        "ar" | "ara" | "arabic" => "ar",
        "he" | "heb" | "hebrew" => "he",
        "hi" | "hin" | "hindi" => "hi",
        "tr" | "tur" | "turkish" => "tr",
        "cs" | "ces" | "cze" | "czech" => "cs",
        "el" | "ell" | "gre" | "greek" => "el",
        "hu" | "hun" | "hungarian" => "hu",
        "ro" | "ron" | "rum" | "romanian" => "ro",
        "th" | "tha" | "thai" => "th",
        "uk" | "ukr" | "ukrainian" => "uk",
        "vi" | "vie" | "vietnamese" => "vi",
        _ => return None,
    })
}

fn content_hash(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

#[derive(Default)]
struct Tally {
    adopted: usize,
    reaped: usize,
    skipped: usize,
    errors: Vec<String>,
}

impl From<Tally> for SidecarTally {
    fn from(tally: Tally) -> Self {
        Self {
            adopted: tally.adopted,
            reaped: tally.reaped,
            skipped: tally.skipped,
            errors: tally.errors,
        }
    }
}

/// `Sidecars.reconcile_all/1` over the files the library chose sidecars for.
#[allow(
    clippy::too_many_lines,
    reason = "one reconcile/tally pass mirroring Sidecars.reconcile_dir/5"
)]
pub(crate) async fn reconcile(
    service: &Subtitles,
    files: &[SidecarReconcileFile],
) -> Result<SidecarTally, String> {
    let mut tally = Tally::default();
    for file in files {
        let existing = subtitles::Entity::find()
            .filter(subtitles::Column::MediaFileId.eq(DbUuid(file.media_file_id)))
            .all(service.db.conn())
            .await
            .map_err(|error| error.to_string())?;
        let on_disk: HashSet<&str> = file
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        let known: HashSet<&str> = existing.iter().map(|row| row.file_path.as_str()).collect();

        for row in &existing {
            if on_disk.contains(row.file_path.as_str()) {
                continue;
            }
            let track_ref = row.id.0.to_string();
            if let Err(error) = service
                .delete_offset_for_track(file.media_file_id, &track_ref)
                .await
            {
                tracing::debug!(
                    media_file_id = %file.media_file_id,
                    track_ref = %track_ref,
                    %error,
                    "Could not delete subtitle track settings for reaped row"
                );
            }
            match subtitles::Entity::delete_by_id(row.id)
                .exec(service.db.conn())
                .await
            {
                Ok(_) => tally.reaped += 1,
                Err(error) => tracing::warn!(
                    subtitle_id = %row.id.0,
                    %error,
                    "Could not reap vanished subtitle row"
                ),
            }
        }

        for entry in &file.entries {
            if known.contains(entry.path.as_str()) {
                continue;
            }
            let Some(content) = &entry.content else {
                tally.skipped += 1;
                continue;
            };
            let format = match detect(content) {
                Ok(format) => format,
                Err(error) => {
                    tracing::info!(
                        path = %entry.path,
                        ?error,
                        "Sidecar unreadable or unrecognized"
                    );
                    tally.skipped += 1;
                    continue;
                }
            };
            let parsed = parse_filename(&entry.name, &file.media_basename);
            let hash = content_hash(content);
            let now = UtcSeconds::new(service.clock.now());
            let row = subtitles::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                media_file_id: Set(DbUuid(file.media_file_id)),
                language: Set(parsed.language),
                provider: Set("sidecar".into()),
                subtitle_hash: Set(hash),
                file_path: Set(entry.path.clone()),
                format: Set(format.to_owned()),
                rating: Set(None),
                download_count: Set(None),
                hearing_impaired: Set(parsed.hearing_impaired),
                inserted_at: Set(now),
                updated_at: Set(now),
                origin: Set("sidecar".into()),
                forced: Set(parsed.forced),
            };
            match row.insert(service.db.conn()).await {
                Ok(subtitle) => {
                    tally.adopted += 1;
                    if let Some(jobs) = &service.jobs {
                        let job = crate::jobs::SUBTITLE_RESYNC.new_job(serde_json::json!({
                            "media_file_id": file.media_file_id.to_string(),
                            "track_ref": subtitle.id.0.to_string(),
                        }));
                        if let Err(error) = jobs.insert(job).await {
                            tracing::warn!(
                                media_file_id = %file.media_file_id,
                                track_ref = %subtitle.id.0,
                                %error,
                                "Failed to enqueue subtitle re-sync"
                            );
                        }
                    }
                }
                Err(error) => {
                    // The common cause is the (media_file_id, subtitle_hash)
                    // unique index: two byte-identical sidecars for one file.
                    tracing::info!(
                        path = %entry.path,
                        %error,
                        "Sidecar not adopted"
                    );
                    tally.skipped += 1;
                }
            }
        }
    }
    Ok(tally.into())
}

impl Subtitles {
    /// Reconciles sidecar subtitle rows for the files the library found
    /// (`Subtitles.Sidecars.reconcile_all/1`).
    pub async fn reconcile_sidecars(
        &self,
        files: &[SidecarReconcileFile],
    ) -> Result<SidecarTally, String> {
        reconcile(self, files).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_filename_matches_elixir() {
        let plain = parse_filename("Movie.srt", "Movie");
        assert_eq!(plain.language, "und");
        assert!(!plain.forced && !plain.hearing_impaired);
        assert_eq!(parse_filename("Movie.en.srt", "Movie").language, "en");
        assert_eq!(parse_filename("Movie.eng.srt", "Movie").language, "en");
        assert_eq!(parse_filename("Movie.English.srt", "Movie").language, "en");
        assert_eq!(parse_filename("Movie.EN.srt", "Movie").language, "en");
        assert_eq!(
            parse_filename("Movie.Portuguese.srt", "Movie").language,
            "pt"
        );
        assert_eq!(parse_filename("MOVIE.EN.SRT", "Movie").language, "en");
        let forced = parse_filename("Movie.en.forced.srt", "Movie");
        assert_eq!((forced.language.as_str(), forced.forced), ("en", true));
        for tag in ["sdh", "cc"] {
            let parsed = parse_filename(&format!("Movie.en.{tag}.srt"), "Movie");
            assert_eq!(parsed.language, "en");
            assert!(parsed.hearing_impaired);
        }
        let hindi = parse_filename("Movie.hi.srt", "Movie");
        assert_eq!(
            (hindi.language.as_str(), hindi.hearing_impaired),
            ("hi", false)
        );
        let flag_only = parse_filename("Movie.forced.srt", "Movie");
        assert_eq!(
            (flag_only.language.as_str(), flag_only.forced),
            ("und", true)
        );
        assert_eq!(parse_filename("Movie.HDR.en.srt", "Movie").language, "en");
        assert_eq!(
            parse_filename("Some.Movie.2019.1080p.es.srt", "Some.Movie.2019.1080p").language,
            "es"
        );
        assert_eq!(
            parse_filename("Movie.Sequel.en.srt", "Movie").language,
            "en"
        );
        let bare = parse_filename("Some.Movie.2019.1080p.srt", "Some.Movie.2019.1080p");
        assert_eq!((bare.language.as_str(), bare.forced), ("und", false));
        assert_eq!(hindi, parse_filename("Movie.hi.srt", "Movie"));
    }
}
