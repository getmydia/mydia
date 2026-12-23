//! `.edl` commercial-break sidecars (Elixir `Mydia.Library.EdlSidecars` and
//! `Mydia.Library.Edl`): a scan turns the file beside a media file into
//! `media_segments` rows with `type: "commercial"` and `source: "edl"`,
//! replaces them when the sidecar changes, and deletes them when it
//! disappears. Only storage `ls` and reads touch the filesystem, so S3
//! libraries work; a failure to list or read keeps the rows already stored.

use std::collections::BTreeMap;
use std::path::Path;

use mydia_db::DbError;
use mydia_db::types::{DbFloat, DbUuid, UtcSeconds};
use sea_orm::{
    ActiveValue::Set, ColumnTrait as _, EntityTrait as _, QueryFilter as _, QueryOrder as _,
};
use uuid::Uuid;

use crate::Library;
use crate::entities::{media_files, media_segments};
use crate::maintenance::dirs;
use crate::sidecar_reconcile::{basename_for, dir_of};
use crate::storage::{Storage, join};

const SOURCE: &str = "edl";
const TYPE_COMMERCIAL: &str = "commercial";

/// `Edl.parse/1`'s limits: `media_segments.start_ms`/`end_ms` are `integer`
/// columns (int4 on PostgreSQL), and a single timestamp part may not exceed
/// a value large enough to overflow the float arithmetic.
const MAX_MS: i64 = 2_147_483_647;
const MAX_PART: f64 = 2_147_483.647;

/// `Edl`'s kept actions: `0` (cut) and `3` (commercial break), both stored as
/// commercial breaks. A mute (`1`) or scene marker (`2`) is not skippable.
const KEPT_ACTIONS: [&str; 2] = ["0", "3"];

/// `EdlSidecars`'s tally: files that gained breaks, files whose breaks
/// changed (including to none), files whose sidecar is gone, and the
/// directories or sidecars that could not be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EdlTally {
    pub adopted: usize,
    pub updated: usize,
    pub reaped: usize,
    pub errors: Vec<String>,
}

/// `Edl.parse/1`: the file's commercial breaks as `(start_ms, end_ms)`,
/// sorted by start, with overlapping or touching ranges merged. Frame-number
/// lines and lines that do not parse are dropped; the parser never fails.
#[must_use]
fn parse(content: &str) -> Vec<(i32, i32)> {
    let mut ranges: Vec<(i32, i32)> = content.lines().filter_map(parse_line).collect();
    ranges.sort_unstable();
    merge(ranges)
}

fn parse_line(line: &str) -> Option<(i32, i32)> {
    let parts: Vec<&str> = line.split_whitespace().collect();
    match *parts.as_slice() {
        [start, stop] => range(start, stop),
        [start, stop, action] if KEPT_ACTIONS.contains(&action) => range(start, stop),
        _ => None,
    }
}

fn range(start: &str, stop: &str) -> Option<(i32, i32)> {
    let start_ms = to_ms(start)?;
    let end_ms = to_ms(stop)?;
    if end_ms <= start_ms || end_ms > MAX_MS {
        return None;
    }
    Some((i32::try_from(start_ms).ok()?, i32::try_from(end_ms).ok()?))
}

/// `ss.sss`, `mm:ss.sss` or `hh:mm:ss.sss` to whole milliseconds.
fn to_ms(time: &str) -> Option<i64> {
    let parts: Vec<&str> = time.split(':').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let mut seconds = 0.0;
    for part in parts {
        let value = parse_float(part)?;
        if !(0.0..=MAX_PART).contains(&value) {
            return None;
        }
        seconds = seconds * 60.0 + value;
    }
    // Bounded by `MAX_PART` and three parts, so the cast cannot truncate
    // beyond the stored range this value is checked against.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "three parts of at most MAX_PART keep the value well inside i64"
    )]
    let millis = (seconds * 1000.0).round() as i64;
    Some(millis)
}

/// Elixir's `Float.parse/1` for a whole string: an optional sign, digits,
/// an optional fraction of one or more digits, and an optional exponent
/// without requiring a fraction (`1e3` parses). Anything else, including an
/// overflowing value, is rejected.
fn parse_float(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let mut at = 0;
    if at < bytes.len() && (bytes[at] == b'+' || bytes[at] == b'-') {
        at += 1;
    }
    let integer = at;
    while at < bytes.len() && bytes[at].is_ascii_digit() {
        at += 1;
    }
    if at == integer {
        return None;
    }
    if at < bytes.len() && bytes[at] == b'.' {
        let fraction = at + 1;
        let mut end = fraction;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end > fraction {
            at = end;
        }
    }
    if at < bytes.len() && (bytes[at] == b'e' || bytes[at] == b'E') {
        let mut end = at + 1;
        if end < bytes.len() && (bytes[end] == b'+' || bytes[end] == b'-') {
            end += 1;
        }
        let exponent = end;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end > exponent {
            at = end;
        }
    }
    if at != bytes.len() {
        return None;
    }
    text.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn merge(mut ranges: Vec<(i32, i32)>) -> Vec<(i32, i32)> {
    let mut merged: Vec<(i32, i32)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges.drain(..) {
        match merged.last_mut() {
            Some((_, previous_end)) if start <= *previous_end => {
                *previous_end = (*previous_end).max(end);
            }
            _ => merged.push((start, end)),
        }
    }
    merged
}

fn is_edl_name(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("edl"))
}

/// The first entry whose stem is exactly `media_basename` and whose
/// extension is `.edl`, case-insensitively (`EdlSidecars.sidecar_name/2`).
fn sidecar_name<'a>(entries: &'a [String], media_basename: &str) -> Option<&'a str> {
    entries
        .iter()
        .find(|entry| is_edl_name(entry) && basename_for(entry) == media_basename)
        .map(String::as_str)
}

fn failed(mut tally: EdlTally, library_path_id: Uuid, error: impl std::fmt::Display) -> EdlTally {
    tracing::warn!(
        library_path_id = %library_path_id,
        error = %error,
        "EDL sidecar reconciliation failed"
    );
    tally.errors.push(error.to_string());
    tally
}

impl Library {
    /// Reconciles the `.edl` commercial breaks of one library path's media
    /// files (`EdlSidecars.reconcile_library/2`). Logs and never fails: a
    /// broken directory or sidecar keeps the breaks already stored.
    pub(crate) async fn reconcile_library_edl(&self, library_path_id: Uuid) -> EdlTally {
        let mut tally = EdlTally::default();
        let rows = match media_files::Entity::find()
            .filter(media_files::Column::LibraryPathId.eq(DbUuid(library_path_id)))
            .filter(media_files::Column::TrashedAt.is_null())
            .all(self.db.conn())
            .await
        {
            Ok(rows) => rows,
            Err(error) => return failed(tally, library_path_id, error),
        };
        let roots = match self.library_roots(&[library_path_id]).await {
            Ok(roots) => roots,
            Err(error) => return failed(tally, library_path_id, error),
        };
        let mut groups: BTreeMap<String, Vec<(Uuid, String)>> = BTreeMap::new();
        for row in &rows {
            let (Some(lp_id), Some(relative)) = (
                row.library_path_id.map(|id| id.0),
                row.relative_path.as_deref(),
            ) else {
                continue;
            };
            let Some(root) = roots.get(&lp_id) else {
                continue;
            };
            let path = dirs::join_storage(root, relative);
            groups
                .entry(dir_of(&path))
                .or_default()
                .push((row.id.0, basename_for(&path)));
        }

        let storage = self.storage();
        for (dir, files) in groups {
            let entries = match storage.ls(&dir).await {
                Ok(entries) => entries,
                Err(error) => {
                    tracing::warn!(
                        directory = %dir,
                        reason = %error,
                        "Could not list directory for EDL sidecars"
                    );
                    tally.errors.push(format!("{dir}: {error}"));
                    continue;
                }
            };
            for (media_file_id, media_basename) in files {
                if let Err(error) = self
                    .reconcile_edl_file(
                        &storage,
                        &dir,
                        &entries,
                        media_file_id,
                        &media_basename,
                        &mut tally,
                    )
                    .await
                {
                    return failed(tally, library_path_id, error);
                }
            }
        }

        if tally.adopted + tally.updated + tally.reaped > 0 {
            tracing::info!(
                library_path_id = %library_path_id,
                adopted = tally.adopted,
                updated = tally.updated,
                reaped = tally.reaped,
                "EDL sidecars reconciled"
            );
        }
        tally
    }

    /// One media file's `.edl` sidecar among its directory's `entries`
    /// (`EdlSidecars.reconcile_file/4`): adopt, update, reap or leave alone.
    async fn reconcile_edl_file(
        &self,
        storage: &Storage,
        dir: &str,
        entries: &[String],
        media_file_id: Uuid,
        media_basename: &str,
        tally: &mut EdlTally,
    ) -> Result<(), DbError> {
        let existing = self.edl_ranges(media_file_id).await?;
        let Some(name) = sidecar_name(entries, media_basename) else {
            if !existing.is_empty() {
                self.replace_edl_ranges(media_file_id, &[]).await?;
                tally.reaped += 1;
            }
            return Ok(());
        };
        let path = join(dir, name);
        let content = match storage.at(&path).await {
            Ok(source) => match source.read().await {
                Ok(content) => content,
                Err(error) => {
                    tracing::warn!(path = %path, reason = %error, "Could not read EDL sidecar");
                    tally.errors.push(format!("{path}: {error}"));
                    return Ok(());
                }
            },
            Err(error) => {
                tracing::warn!(path = %path, reason = %error, "Could not read EDL sidecar");
                tally.errors.push(format!("{path}: {error}"));
                return Ok(());
            }
        };
        let ranges = parse(&String::from_utf8_lossy(&content));
        if ranges == existing {
            return Ok(());
        }
        self.replace_edl_ranges(media_file_id, &ranges).await?;
        if existing.is_empty() {
            tally.adopted += 1;
        } else {
            tally.updated += 1;
        }
        Ok(())
    }

    /// The file's stored `.edl` ranges by start
    /// (`EdlSidecars.existing_ranges/1`).
    async fn edl_ranges(&self, media_file_id: Uuid) -> Result<Vec<(i32, i32)>, DbError> {
        let rows = media_segments::Entity::find()
            .filter(media_segments::Column::MediaFileId.eq(DbUuid(media_file_id)))
            .filter(media_segments::Column::Source.eq(SOURCE))
            .order_by_asc(media_segments::Column::StartMs)
            .all(self.db.conn())
            .await?;
        Ok(rows
            .into_iter()
            .map(|segment| (segment.start_ms, segment.end_ms))
            .collect())
    }

    /// Replaces the file's `.edl` rows in one transaction
    /// (`EdlSidecars.replace/2`).
    async fn replace_edl_ranges(
        &self,
        media_file_id: Uuid,
        ranges: &[(i32, i32)],
    ) -> Result<(), DbError> {
        let file = DbUuid(media_file_id);
        let now = UtcSeconds::new(self.clock.now());
        let rows: Vec<media_segments::ActiveModel> = ranges
            .iter()
            .map(|(start_ms, end_ms)| media_segments::ActiveModel {
                id: Set(DbUuid(Uuid::new_v4())),
                media_file_id: Set(file),
                r#type: Set(TYPE_COMMERCIAL.to_owned()),
                start_ms: Set(*start_ms),
                end_ms: Set(*end_ms),
                source: Set(SOURCE.to_owned()),
                confidence: Set(DbFloat(1.0)),
                inserted_at: Set(now),
                updated_at: Set(now),
            })
            .collect();
        self.db
            .write_txn(move |txn| {
                Box::pin(async move {
                    media_segments::Entity::delete_many()
                        .filter(media_segments::Column::MediaFileId.eq(file))
                        .filter(media_segments::Column::Source.eq(SOURCE))
                        .exec(txn)
                        .await?;
                    if !rows.is_empty() {
                        media_segments::Entity::insert_many(rows).exec(txn).await?;
                    }
                    Ok(())
                })
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_comskip_output_with_tabs_crlf_and_a_trailing_blank_line() {
        assert_eq!(
            parse("0.00\t25.03\t0\r\n612.48\t735.10\t3\r\n\r\n"),
            vec![(0, 25_030), (612_480, 735_100)]
        );
    }

    #[test]
    fn reads_hh_mm_ss_and_mm_ss_timestamps() {
        assert_eq!(parse("00:10:12.500 00:12:00 3\n"), vec![(612_500, 720_000)]);
        assert_eq!(parse("10:12.5 12:00 0"), vec![(612_500, 720_000)]);
    }

    #[test]
    fn treats_a_line_with_no_action_as_a_cut() {
        assert_eq!(parse("5 10"), vec![(5_000, 10_000)]);
    }

    #[test]
    fn drops_mute_scene_marker_and_unknown_actions() {
        assert!(parse("5 10 1\n20 30 2\n40 50 7").is_empty());
    }

    #[test]
    fn drops_frame_number_lines_and_lines_it_cannot_parse() {
        assert!(parse("#100 #200 0").is_empty());
        assert!(parse("hello\n5 x 0\n").is_empty());
        assert!(parse("5 10 0 extra").is_empty());
        assert!(parse("").is_empty());
    }

    #[test]
    fn drops_reversed_and_zero_length_ranges() {
        assert!(parse("10 5 0\n7 7 0").is_empty());
    }

    #[test]
    fn sorts_and_merges_overlapping_and_touching_ranges() {
        assert_eq!(
            parse("50 60 0\n10 20 0\n15 30 3\n30 40 0"),
            vec![(10_000, 40_000), (50_000, 60_000)]
        );
    }

    #[test]
    fn drops_ranges_past_the_integer_column_limit() {
        assert_eq!(parse("0 2147484 0\n5 10 0"), vec![(5_000, 10_000)]);
    }

    #[test]
    fn drops_times_so_large_the_arithmetic_would_overflow() {
        assert_eq!(parse("0 1.0e308 0\n5 10 0"), vec![(5_000, 10_000)]);
        assert_eq!(
            parse("1.0e308:00:00 1.0e308:00:01 0\n5 10 0"),
            vec![(5_000, 10_000)]
        );
    }

    #[test]
    fn drops_negative_times() {
        assert!(parse("-5 10 0").is_empty());
    }

    #[test]
    fn float_parsing_matches_elixir() {
        assert_eq!(parse_float("1e3"), Some(1000.0));
        assert_eq!(parse_float("1."), None);
        assert_eq!(parse_float(".5"), None);
        assert_eq!(parse_float("+5"), Some(5.0));
        assert_eq!(parse_float("1_0"), None);
        assert_eq!(parse_float("1.0e308"), Some(1.0e308));
        assert_eq!(parse_float("1e400"), None);
        assert_eq!(parse_float("0x10"), None);
        assert_eq!(parse_float("01"), Some(1.0));
    }

    #[test]
    fn sidecar_names_match_an_exact_stem_and_a_case_insensitive_extension() {
        let entries = vec![
            "Show S01E01.en.edl".to_owned(),
            "Show S01E01.EDL".to_owned(),
            "Show S01E01.srt".to_owned(),
        ];
        assert_eq!(
            sidecar_name(&entries, "Show S01E01"),
            Some("Show S01E01.EDL")
        );
        assert_eq!(
            sidecar_name(&entries, "Show S01E01.en"),
            Some("Show S01E01.en.edl")
        );
        assert_eq!(sidecar_name(&entries, "Show S01E02"), None);
    }
}
