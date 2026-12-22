import type { components } from "../../api/schema";
import type { useT } from "../../i18n";

type T = ReturnType<typeof useT>;
type BatchSearch = components["schemas"]["LibraryBatchSearchResponse"];
type MissingSearchAll = components["schemas"]["LibraryCalendarMissingSearchAllResponse"];

/** The flash Elixir shows when a search job already exists (its 60 s uniqueness window). */
export function alreadySearchingMessage(t: T): string {
  return t("Already searching for these items");
}

/** `SearchEvents.auto_search_download/2`'s flash; a deduped repeat names the existing job. */
export function itemSearchMessage(t: T, type: string, title: string, conflict: boolean): string {
  if (conflict) {
    return alreadySearchingMessage(t);
  }
  return type === "movie"
    ? t("Searching indexers for %{title}...", { title })
    : t("Searching for all missing episodes of %{title}...", { title });
}

/** `SearchEvents.auto_search_season/2`'s flash. */
export function seasonSearchMessage(t: T, season: number, conflict: boolean): string {
  if (conflict) {
    return alreadySearchingMessage(t);
  }
  return t("Searching for season %{season} (preferring season pack)...", { season });
}

/** `SearchEvents.auto_search_episode/2`'s flash (Elixir interpolates the raw numbers). */
export function episodeSearchMessage(
  t: T,
  season: number,
  episode: number,
  conflict: boolean,
): string {
  if (conflict) {
    return alreadySearchingMessage(t);
  }
  return t("Searching for S%{season}E%{episode}...", { season, episode });
}

/** `MediaLive.Index.Messages.auto_search_flash/2`, with conflicts reported by the batch route. */
export function batchAutoSearchFlash(t: T, result: BatchSearch): string {
  if (result.queued === 0 && result.already_queued > 0) {
    return alreadySearchingMessage(t);
  }
  if (result.queued === 0 && result.skipped === 0) {
    return t("Nothing to search");
  }
  if (result.queued === 0 && result.skipped === 1) {
    return t("Nothing to search. The selected item does not need a search.");
  }
  if (result.queued === 0) {
    return t("Nothing to search. None of the %{skipped} selected items need a search.", {
      skipped: result.skipped,
    });
  }
  if (result.skipped === 0) {
    return t.nt("Queued %{count} search", "Queued %{count} searches", result.queued);
  }
  if (result.skipped === 1) {
    return t.nt(
      "Queued %{count} search, skipped 1 that does not need one",
      "Queued %{count} searches, skipped 1 that does not need one",
      result.queued,
    );
  }
  return t.nt(
    "Queued %{count} search, skipped %{skipped} that do not need one",
    "Queued %{count} searches, skipped %{skipped} that do not need one",
    result.queued,
    { skipped: result.skipped },
  );
}

/** `CalendarLive.Index.queue_all_missing/2` and `queue_missing_entry/2`. */
export function missingEntrySearchMessage(t: T, title: string, conflict: boolean): string {
  if (conflict) {
    return alreadySearchingMessage(t);
  }
  return t("Searching for %{title}", { title });
}

/** `CalendarLive.Index.queue_all_missing/2`'s flash. */
export function missingSearchAllMessage(t: T, result: MissingSearchAll): string {
  if (result.total === 0) {
    return t("Nothing is missing");
  }
  if (result.queued === 0) {
    return alreadySearchingMessage(t);
  }
  return t.nt(
    "Searching for 1 missing item",
    "Searching for %{count} missing items",
    result.queued,
  );
}
