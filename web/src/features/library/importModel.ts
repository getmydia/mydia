import type { components } from "../../api/schema";

type Vars = Record<string, string | number>;

/** The `useT()` translator shape (English msgids with gettext contexts and plurals). */
export interface Translate {
  (msgid: string, vars?: Vars): string;
  pt(context: string, msgid: string, vars?: Vars): string;
  nt(singular: string, plural: string, n: number, vars?: Vars): string;
  npt(context: string, singular: string, plural: string, n: number, vars?: Vars): string;
}

export type T = Translate;

export type LibraryCount = components["schemas"]["LibraryImportLibraryCount"];
export type LibraryCounts = components["schemas"]["LibraryImportLibraryCounts"];
export type CandidatePage = components["schemas"]["LibraryCandidatePage"];
export type Group = components["schemas"]["LibraryImportCandidateGroup"];
export type Candidate = components["schemas"]["LibraryImportCandidate"];
export type ImportRun = components["schemas"]["LibraryImportRun"];
export type BandCounts = components["schemas"]["LibraryBandCounts"];
export type BulkSelection = components["schemas"]["LibraryCandidateBulkSelection"];
export type EpisodeUpdate = components["schemas"]["LibraryImportEpisodeUpdate"];
export type MatchInput = components["schemas"]["LibraryGroupMatchInput"];
export type SearchResult = components["schemas"]["SearchResult"];
export type DiscoverItem = components["schemas"]["DiscoverItem"];

export const importKey = ["library", "import"] as const;

export type BandKey = "all" | "ready" | "needs_attention" | "no_match" | "queued" | "ignored";
export type ReviewBand = "all" | "ready" | "needs_attention" | "no_match";
export type CandidateStatus = "pending" | "queued" | "ignored";

export const BANDS: BandKey[] = [
  "all",
  "ready",
  "needs_attention",
  "no_match",
  "queued",
  "ignored",
];

export const PAGE_SIZE = 50;
export const MAX_ID_BINDS = 500;

/** `ImportMediaLive.Index.status_for_band/1`: queued and ignored are statuses, not bands. */
export function statusForBand(band: BandKey): { status: CandidateStatus; band: ReviewBand } {
  if (band === "queued") {
    return { status: "queued", band: "all" };
  }
  if (band === "ignored") {
    return { status: "ignored", band: "all" };
  }
  return { status: "pending", band };
}

export function bandChipLabel(t: T, band: BandKey): string {
  switch (band) {
    case "all":
      return t.pt("import band", "All");
    case "ready":
      return t.pt("import band", "Ready");
    case "needs_attention":
      return t.pt("import band", "Needs attention");
    case "no_match":
      return t.pt("import band", "No match");
    case "queued":
      return t.pt("import band", "Queued");
    case "ignored":
      return t.pt("import band", "Ignored");
  }
}

export function bandCount(counts: BandCounts | undefined, band: BandKey): number {
  if (!counts) {
    return 0;
  }
  return band === "all" ? counts.total : counts[band];
}

export function bandBadgeLabel(t: T, band: string): string {
  if (band === "ready") {
    return t.pt("import band badge", "ready");
  }
  if (band === "needs_attention") {
    return t.pt("import band badge", "needs attention");
  }
  if (band === "no_match") {
    return t.pt("import band badge", "no match");
  }
  return band;
}

export function bandBadgeClass(band: string): string {
  if (band === "ready") {
    return "badge-success";
  }
  if (band === "needs_attention") {
    return "badge-warning";
  }
  if (band === "no_match") {
    return "badge-error";
  }
  return "badge-ghost";
}

/** `LibraryResolver.resolve_library_path_id/2` against the importable paths the API returns. */
export function resolveLibraryId(
  libraries: LibraryCount[],
  search: Record<string, unknown>,
): string | null {
  const first = libraries[0]?.library_path_id ?? null;
  const str = (v: unknown) => (typeof v === "string" && v !== "" ? v : null);
  const explicit = str(search.library_path_id) ?? str(search.library_id) ?? str(search.library);
  if (explicit) {
    if (libraries.some((l) => l.library_path_id === explicit)) {
      return explicit;
    }
    return first;
  }
  const type = str(search.type) ?? str(search.library_type);
  if (type === "movies" || type === "movie") {
    return (
      libraries.find((l) => l.library_type === "movies")?.library_path_id ??
      libraries.find((l) => l.library_type === "mixed")?.library_path_id ??
      first
    );
  }
  if (type === "tv" || type === "series" || type === "tv_show" || type === "shows") {
    return (
      libraries.find((l) => l.library_type === "series")?.library_path_id ??
      libraries.find((l) => l.library_type === "mixed")?.library_path_id ??
      first
    );
  }
  return first;
}

/** The picker label: the path's last segment (the API has no `name`). */
export function libraryLabel(library: LibraryCount): string {
  const parts = library.path.split("/").filter(Boolean);
  return parts.at(-1) ?? library.path;
}

/** `SelectionScope`: none, explicit page anchors, or a filter plus exclusions. */
export type Selection =
  | { mode: "none" }
  | { mode: "page"; keys: Set<string> }
  | { mode: "filter"; excluded: Set<string> };

export const emptySelection = (): Selection => ({ mode: "none" });

export function toggleSelection(sel: Selection, anchorKey: string): Selection {
  if (sel.mode === "filter") {
    const excluded = new Set(sel.excluded);
    if (excluded.has(anchorKey)) {
      excluded.delete(anchorKey);
    } else if (excluded.size < MAX_ID_BINDS) {
      excluded.add(anchorKey);
    } else {
      return sel;
    }
    return { mode: "filter", excluded };
  }
  const keys = new Set(sel.mode === "page" ? sel.keys : []);
  if (keys.has(anchorKey)) {
    keys.delete(anchorKey);
  } else if (keys.size < MAX_ID_BINDS) {
    keys.add(anchorKey);
  } else {
    return sel;
  }
  return keys.size === 0 ? emptySelection() : { mode: "page", keys };
}

export function selectPageSelection(anchorKeys: string[]): Selection {
  const keys = new Set(anchorKeys.slice(0, MAX_ID_BINDS));
  return keys.size === 0 ? emptySelection() : { mode: "page", keys };
}

export function selectAllMatchingSelection(): Selection {
  return { mode: "filter", excluded: new Set() };
}

export function isSelected(sel: Selection, anchorKey: string): boolean {
  if (sel.mode === "none") {
    return false;
  }
  if (sel.mode === "page") {
    return sel.keys.has(anchorKey);
  }
  return !sel.excluded.has(anchorKey);
}

export function selectionCount(sel: Selection, groups: Group[]): number {
  if (sel.mode === "none") {
    return 0;
  }
  if (sel.mode === "page") {
    return sel.keys.size;
  }
  return groups.filter((g) => !sel.excluded.has(g.anchor_key)).length;
}

/** Serializes a selection into the API's `BulkSelection` shape. */
export function selectionPayload(
  sel: Selection,
  opts: {
    libraryPathId: string;
    status: CandidateStatus;
    band: ReviewBand;
    q: string;
    expectedFiles?: number;
  },
): BulkSelection {
  const base: BulkSelection = {
    library_path_id: opts.libraryPathId,
    status: opts.status,
  };
  if (opts.expectedFiles !== undefined) {
    base.expected_files = opts.expectedFiles;
  }
  if (sel.mode === "page") {
    return { ...base, anchor_keys: [...sel.keys].sort() };
  }
  if (sel.mode === "filter") {
    return {
      ...base,
      all_matching: true,
      band: opts.band,
      q: opts.q.trim() ? opts.q : undefined,
      excluded_anchor_keys: [...sel.excluded].sort(),
    };
  }
  return { ...base, anchor_keys: [] };
}

export function providerLabel(t: T, provider: string | null | undefined): string {
  if (provider === "tvdb") {
    return "TVDB";
  }
  if (provider === "tmdb") {
    return "TMDB";
  }
  return t("Provider");
}

/** `Labels.suggestion_line/1`. */
export function suggestionLine(t: T, group: Group): string {
  if (!group.provider_id) {
    return t("No provider match");
  }
  if (group.provider_type === "local" && !group.suggested_title) {
    return t("→ Local show");
  }
  if (!group.suggested_title) {
    return t("→ %{provider} %{id}", {
      provider: providerLabel(t, group.provider_type),
      id: group.provider_id,
    });
  }
  const year = group.suggested_year ? ` (${group.suggested_year})` : "";
  return `→ ${group.suggested_title}${year}`;
}

export function disagreementLabel(t: T, group: Group): string | null {
  if (group.provider_count > 1) {
    return t.nt("%{count} conflicting match", "%{count} conflicting matches", group.provider_count);
  }
  return null;
}

export function groupErrorLabel(t: T, group: Group): string | null {
  if (group.distinct_error_count > 1) {
    return t.nt(
      "%{count} file couldn't import",
      "%{count} files couldn't import",
      group.error_count,
    );
  }
  return group.queue_error ?? null;
}

/** `Labels.delete_summary/2`. */
export function deleteSummary(t: T, files: number, groups: number): string {
  if (groups === 1) {
    return t.nt(
      "Permanently delete %{count} file in 1 group from disk? This cannot be undone.",
      "Permanently delete %{count} files in 1 group from disk? This cannot be undone.",
      files,
    );
  }
  return t.nt(
    "Permanently delete %{count} file in %{groups} groups from disk? This cannot be undone.",
    "Permanently delete %{count} files in %{groups} groups from disk? This cannot be undone.",
    files,
    { groups },
  );
}

/** `Messages.cleared_message/1`. */
export function clearedMessage(t: T, candidates: number): string {
  if (candidates === 0) {
    return t("Nothing to clear. Dismissed decisions are preserved.");
  }
  return t.nt(
    "Cleared %{count} scan result. Dismissed decisions are preserved.",
    "Cleared %{count} scan results. Dismissed decisions are preserved.",
    candidates,
  );
}

/** `Messages.queue_message/2`. */
export function queueMessage(t: T, queued: number, skipped: number): string {
  if (skipped === 0) {
    return t.nt("Queued %{count} group for import.", "Queued %{count} groups for import.", queued);
  }
  if (queued === 0) {
    return t.nt(
      "Nothing queued. %{count} group has nothing to import from.",
      "Nothing queued. %{count} groups have nothing to import from.",
      skipped,
    );
  }
  return t.nt(
    "Queued %{count} group for import. %{skipped} skipped, nothing to import from.",
    "Queued %{count} groups for import. %{skipped} skipped, nothing to import from.",
    queued,
    { skipped },
  );
}

/** URL-safe base64 of the anchor key, safe inside a DOM id (`ImportCandidateGroup.dom_id/1`). */
export function groupDomKey(anchorKey: string): string {
  try {
    const bytes = new TextEncoder().encode(anchorKey);
    let bin = "";
    for (const b of bytes) {
      bin += String.fromCharCode(b);
    }
    return btoa(bin).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  } catch {
    return anchorKey.replace(/[^a-zA-Z0-9_-]/g, "_");
  }
}

export function basename(path: string | null | undefined): string {
  if (!path) {
    return "";
  }
  const i = path.lastIndexOf("/");
  return i < 0 ? path : path.slice(i + 1);
}

export function folderOf(path: string | null | undefined): string | null {
  if (!path) {
    return null;
  }
  const i = path.lastIndexOf("/");
  if (i <= 0) {
    return null;
  }
  const dir = path.slice(0, i);
  return dir === "/" || dir === "." ? null : dir;
}

function pad2(n: number): string {
  return String(n).padStart(2, "0");
}

export function episodeBadge(
  t: T,
  candidate: Pick<Candidate, "season_number" | "episode_number">,
): { known: boolean; label: string } {
  const season = candidate.season_number ?? null;
  const episode = candidate.episode_number ?? null;
  if (season !== null && episode !== null) {
    return { known: true, label: `S${pad2(season)}E${pad2(episode)}` };
  }
  if (season !== null) {
    return { known: true, label: `S${pad2(season)}` };
  }
  if (episode !== null) {
    return { known: true, label: `E${pad2(episode)}` };
  }
  return { known: false, label: t("No episode") };
}

export function phaseLabel(t: T, phase: string): string {
  if (phase === "scanning") {
    return t("Finding files");
  }
  if (phase === "matching") {
    return t("Identifying files");
  }
  if (phase === "finished") {
    return t("Finished");
  }
  return phase;
}

export function outcomeLabel(t: T, status: string): string {
  return status === "failed" ? t("Scan failed") : t("Scan stopped");
}

export function outcomeErrorLabel(t: T, status: string): string {
  return status === "failed" ? t("Error details") : t("What happened");
}

export function outcomeAlertClass(status: string): string {
  return status === "failed" ? "alert-error" : "alert-warning";
}

export function outcomeIcon(status: string): "exclamation-triangle" | "stop-circle" {
  return status === "failed" ? "exclamation-triangle" : "stop-circle";
}

export function mediaTypeLabel(t: T, mediaType: string | null | undefined): string {
  if (mediaType === "tv_show") {
    return t("TV Show");
  }
  if (mediaType === "movie") {
    return t("Movie");
  }
  return t("Unknown");
}

export function resultTitle(
  result: Pick<SearchResult, "title" | "name" | "original_title" | "original_name">,
): string {
  return result.title ?? result.name ?? result.original_title ?? result.original_name ?? "";
}

/** `MatchSearch.search_media_type/2`: the library type scopes the search when knowable. */
export function searchMediaType(
  libraryType: string,
  groupMediaType: string | null | undefined,
): "movie" | "tv_show" {
  if (libraryType === "movies") {
    return "movie";
  }
  if (libraryType === "series") {
    return "tv_show";
  }
  if (groupMediaType === "tv_show") {
    return "tv_show";
  }
  if (groupMediaType === "movie") {
    return "movie";
  }
  return "movie";
}

/** `MatchSearch.match_from_result/1`. */
export function matchInput(result: SearchResult): MatchInput {
  return {
    provider_type: result.provider === "tvdb" ? "tvdb" : "tmdb",
    provider_id: result.provider_id,
    title: resultTitle(result) || null,
    year: result.year ?? null,
    media_type: result.media_type,
  };
}
