import { expect, test } from "vitest";
import { msgid, t } from "../../i18n";
import { detail, eventTitle, FEED_HIDDEN_TYPES, PRESENTATION, presentation } from "./presentation";

const ev = (type: string, metadata: Record<string, unknown> = {}, severity = "info") => ({
  type,
  metadata,
  severity,
});

test("the_table_registers_every_elixir_type", () => {
  expect(Object.keys(PRESENTATION)).toHaveLength(51);
  expect(FEED_HIDDEN_TYPES).toEqual(["plugin.http_request", "smart_space.run"]);
  expect(PRESENTATION["media_item.updated"]).toEqual({
    icon: "arrow-path",
    color: "text-info",
    title: msgid("Updated", "event title"),
  });
});

test("unknown_types_fall_back_to_severity_and_a_humanized_key", () => {
  expect(presentation(ev("legacy.thing_done", {}, "error"))).toMatchObject({
    icon: "exclamation-circle",
    color: "text-error",
  });
  expect(eventTitle(t, { type: "legacy.thing_done" })).toBe("Legacy thing done");
  expect(presentation(ev("plugin.http_request", {}, "warning")).color).toBe("text-warning");
});

test("details_match_presentation_detail", () => {
  expect(detail(ev("media_item.added", { title: "Akira", media_type: "movie" }))).toBe(
    "Akira (movie)",
  );
  expect(detail(ev("media_item.added", { title: "Akira", media_type: "music" }))).toBe("Akira");
  expect(
    detail(
      ev("media_item.updated", {
        title: "Dune",
        reason: "Category updated",
        changes: {
          category: { old: "movie", new: "anime_movie" },
          metadata_fields: [{ field: "rating" }, "cast", "crew", "genres"],
        },
      }),
    ),
  ).toBe("Dune, category updated (Rating, Cast, Crew +1 more, Category)");
  expect(detail(ev("media_item.monitoring_changed", { title: "Dune", monitored: false }))).toBe(
    "Dune, monitoring disabled",
  );
  expect(detail(ev("media_item.episodes_refreshed", { title: "Lost", episode_count: 1 }))).toBe(
    "Lost, 1 episode",
  );
  expect(
    detail(
      ev("media_item.episode_titles_updated", {
        title: "Lost",
        count: 1,
        changes: [{ season: 1, episode: 2, old: " ", new: "Pilot" }],
      }),
    ),
  ).toBe('Lost, S01E02 "TBA" → "Pilot"');
  expect(
    detail(
      ev("media_file.upgraded", {
        title: "Dune",
        old_resolution: "720p",
        new_resolution: "1080p",
        delta: 40,
      }),
    ),
  ).toBe("Dune, 720p to 1080p (score +40)");
  expect(
    detail(
      ev("media_file.upgraded", {
        title: "Dune",
        reason: "language",
        new_audio_languages: ["en", "ja"],
      }),
    ),
  ).toBe("Dune, audio untagged to EN+JA");
  expect(
    detail(
      ev("media_file.pruned", { title: "Dune", trashed: [1, 2], bytes_reclaimed: 1_610_612_736 }),
    ),
  ).toBe("Dune, 2 files trashed, 1.5 GB reclaimed");
  expect(detail(ev("media_item.library_moved", { title: "Dune", moved: 1, library: "4K" }))).toBe(
    "Dune, 1 file moved to 4K",
  );
  expect(
    detail(
      ev("download.failed", {
        title: "Lost",
        season_number: 1,
        episode_number: 3,
        selected_release: "Lost.S01E03",
      }),
    ),
  ).toBe("Lost S01E03: Lost.S01E03 (Unknown error)");
  expect(
    detail(
      ev("media_request.rejected", {
        title: "Dune",
        year: 2021,
        requester: "ann",
        rejection_reason: "dup",
      }),
    ),
  ).toBe("ann: Dune (2021) (reason: dup)");
  expect(
    detail(ev("job.executed", { job_name: "Scan", items_processed: 3, duration_ms: 12 })),
  ).toBe("Scan, processed 3 items, in 12ms");
  expect(
    detail(ev("search.completed", { title: "Lost", season_number: 2, results_count: 1 })),
  ).toBe("Lost S02, 1 result");
  expect(
    detail(
      ev("search.backoff_applied", {
        title: "Lost",
        season_number: 2,
        reason: "no_results",
        failure_count: 2,
      }),
    ),
  ).toBe("Lost S02 (season 2), no results found, attempt #2, next search unknown");
  expect(detail(ev("plugin.update_available", { slug: "x", current_version: "1" }))).toBe(
    "x 1 to unknown",
  );
  expect(detail(ev("playback.started", {}))).toBeNull();
  expect(detail(ev("playback.finished", { completion_percentage: 100, origin: "web" }))).toBe(
    "100% watched, from web",
  );
  expect(detail(ev("smart_space.cleanup", { description: "Moved 3" }))).toBe("Moved 3");
});
