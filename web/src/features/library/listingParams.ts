/**
 * The listing's URL state, ported from Elixir `MediaLive.Index.ListingParams`
 * and `Accounts.LibraryListingState`: search, filters, sort, the A-Z `letter`
 * and how many rows are on screen (`shown`). Defaults are left out of the
 * URL, so an untouched page keeps a bare path; anything unrecognised parses
 * to its default. The sort and filters are also saved per user and page under
 * the `library_listing` preference, and a visit whose URL sets none of them
 * starts from the saved ones.
 */
import type { components } from "../../api/schema";
import { type Msgid, msgid } from "../../i18n";

export type ListingKind = "movies" | "tv";
export type SortKey = components["schemas"]["LibrarySortKey"];
export type Quality = components["schemas"]["LibraryQuality"];
export type Progress = "missing" | "partial" | "downloading" | "downloaded" | "upcoming";

export const FIRST_PAGE = 50;
export const MAX_SHOWN = 1000;
export const DEFAULT_SORT: SortKey = "title_asc";

export type ListingParams = {
  q: string;
  library: string | null;
  progress: Progress | null;
  monitored: boolean | null;
  quality: Quality | null;
  sort: SortKey;
  letter: string | null;
  shown: number;
};

/** The router's search object: only the keys that differ from their default. */
export type ListingSearch = {
  q?: string;
  library?: string;
  progress?: Progress;
  monitored?: boolean;
  quality?: Quality;
  sort?: SortKey;
  letter?: string;
  shown?: number;
};

export const DEFAULT_PARAMS: ListingParams = {
  q: "",
  library: null,
  progress: null,
  monitored: null,
  quality: null,
  sort: DEFAULT_SORT,
  letter: null,
  shown: FIRST_PAGE,
};

export const PROGRESS: Progress[] = ["missing", "partial", "downloading", "downloaded", "upcoming"];
export const QUALITIES: Quality[] = ["720p", "1080p", "2160p"];

/** `LibraryListing.letters/0`: `#` then a to z. */
export const LETTERS = ["#", ..."abcdefghijklmnopqrstuvwxyz"];

const GENERAL_SORTS: SortKey[] = [
  "title_asc",
  "title_desc",
  "year_desc",
  "year_asc",
  "added_desc",
  "added_asc",
  "rating_desc",
  "rating_asc",
  "size_desc",
  "size_asc",
];
const TV_SORTS: SortKey[] = [
  "last_aired_desc",
  "last_aired_asc",
  "next_aired_asc",
  "next_aired_desc",
  "episode_count_desc",
  "episode_count_asc",
];

/** Elixir's sort `<option>` labels (msgids). */
export const SORT_LABELS: Record<SortKey, Msgid> = {
  title_asc: msgid("Title (A-Z)"),
  title_desc: msgid("Title (Z-A)"),
  year_desc: msgid("Year (Newest)"),
  year_asc: msgid("Year (Oldest)"),
  added_desc: msgid("Added (Newest)"),
  added_asc: msgid("Added (Oldest)"),
  rating_desc: msgid("Rating (High)"),
  rating_asc: msgid("Rating (Low)"),
  size_desc: msgid("Size (Largest)"),
  size_asc: msgid("Size (Smallest)"),
  last_aired_desc: msgid("Last Aired (Recent)"),
  last_aired_asc: msgid("Last Aired (Oldest)"),
  next_aired_asc: msgid("Next Airing (Soon)"),
  next_aired_desc: msgid("Next Airing (Later)"),
  episode_count_desc: msgid("Episodes (Most)"),
  episode_count_asc: msgid("Episodes (Least)"),
};

/** The sort select's groups: `General` everywhere, `TV Shows` only on `/tv`. */
export function sortOptions(
  kind: ListingKind,
): { label: Msgid; options: { value: SortKey; label: Msgid }[] }[] {
  const group = (label: Msgid, keys: SortKey[]) => ({
    label,
    options: keys.map((value) => ({ value, label: SORT_LABELS[value] })),
  });
  return kind === "tv"
    ? [group(msgid("General"), GENERAL_SORTS), group(msgid("TV Shows"), TV_SORTS)]
    : [group(msgid("General"), GENERAL_SORTS)];
}

const sortKeys = (kind: ListingKind): SortKey[] =>
  kind === "tv" ? [...GENERAL_SORTS, ...TV_SORTS] : GENERAL_SORTS;

/** The router parses `true` and `42` out of the query string; read them back as text. */
function text(v: unknown): string | undefined {
  if (typeof v === "string") {
    return v;
  }
  if (typeof v === "number" || typeof v === "boolean") {
    return String(v);
  }
  return undefined;
}

function shown(v: unknown): number {
  const s = text(v);
  if (s === undefined || !/^[+-]?\d+$/.test(s)) {
    return FIRST_PAGE;
  }
  return Math.min(Math.max(Number.parseInt(s, 10), FIRST_PAGE), MAX_SHOWN);
}

/**
 * `ListingParams.parse/2`. The library id is kept as given; the page drops it
 * unless it is one of the libraries it offers. TV-only sorts are not offered
 * on `/movies` and parse to the default there.
 */
export function parseParams(raw: Record<string, unknown>, kind: ListingKind): ListingParams {
  const q = text(raw.q) ?? "";
  const library = text(raw.library);
  const progress = text(raw.progress);
  const monitored = text(raw.monitored);
  const quality = text(raw.quality);
  const sort = text(raw.sort);
  const letter = text(raw.letter)?.toLowerCase();
  return {
    q,
    library: library ? library : null,
    progress: PROGRESS.find((p) => p === progress) ?? null,
    monitored: monitored === "true" ? true : monitored === "false" ? false : null,
    quality: QUALITIES.find((x) => x === quality) ?? null,
    sort: sortKeys(kind).find((k) => k === sort) ?? DEFAULT_SORT,
    letter: letter !== undefined && LETTERS.includes(letter) ? letter : null,
    shown: shown(raw.shown),
  };
}

/** `ListingParams.to_query/1` for the router: default values are left out. */
export function toSearch(p: ListingParams): ListingSearch {
  const s: ListingSearch = {};
  if (p.q !== "") {
    s.q = p.q;
  }
  if (p.library) {
    s.library = p.library;
  }
  if (p.progress) {
    s.progress = p.progress;
  }
  if (p.monitored !== null) {
    s.monitored = p.monitored;
  }
  if (p.quality) {
    s.quality = p.quality;
  }
  if (p.sort !== DEFAULT_SORT) {
    s.sort = p.sort;
  }
  if (p.letter) {
    s.letter = p.letter;
  }
  if (p.shown !== FIRST_PAGE) {
    s.shown = p.shown;
  }
  return s;
}

/** `ListingParams.@remembered_keys`. */
export const REMEMBERED_KEYS = ["library", "progress", "monitored", "quality", "sort"] as const;

/** `to_remembered/1`: the sort and filters as string pairs, defaults left out. */
export function toRemembered(p: ListingParams): Record<string, string> {
  const s = toSearch(p);
  const out: Record<string, string> = {};
  for (const key of REMEMBERED_KEYS) {
    const v = s[key];
    if (v !== undefined) {
      out[key] = String(v);
    }
  }
  return out;
}

/** `listing_in_url?/1`: the URL sets a remembered key, so it wins over the saved state. */
export function listingInUrl(raw: Record<string, unknown>): boolean {
  return REMEMBERED_KEYS.some((key) => raw[key] !== undefined);
}

/** The `library_listing` preference key for a page. */
export const pageKey = (kind: ListingKind) => (kind === "movies" ? "movies" : "tv_shows");

/** `UserPreference.valid_library_listing_entry?/1`: a map of string pairs. */
function stringPairs(v: unknown): v is Record<string, string> {
  return (
    typeof v === "object" &&
    v !== null &&
    !Array.isArray(v) &&
    Object.values(v).every((x) => typeof x === "string")
  );
}

/** `LibraryListingState.get/2`: the saved pairs for a page, or `{}` when missing or malformed. */
export function savedEntry(listing: unknown, kind: ListingKind): Record<string, string> {
  if (typeof listing !== "object" || listing === null) {
    return {};
  }
  const entry = (listing as Record<string, unknown>)[pageKey(kind)];
  return stringPairs(entry) ? entry : {};
}

/**
 * `LibraryListingState.put/3`'s value: the new `library_listing` map with this
 * page's pairs, keeping the other pages' well-formed entries (the server
 * merges only the top level).
 */
export function withSavedEntry(listing: unknown, kind: ListingKind, pairs: Record<string, string>) {
  const out: Record<string, Record<string, string>> = {};
  if (typeof listing === "object" && listing !== null && !Array.isArray(listing)) {
    for (const [key, entry] of Object.entries(listing)) {
      if (stringPairs(entry)) {
        out[key] = entry;
      }
    }
  }
  out[pageKey(kind)] = pairs;
  return out;
}

/**
 * History state of a link whose search means exactly what it says: the page it
 * opens does not add the saved sort and filters.
 */
export const EXACT_LISTING = { exactListing: true } as const;

/**
 * `RememberedListing.restore/3`: when the URL sets no sort or filter, the
 * search with the saved pairs merged in, or `null` when nothing was restored
 * (nothing saved, the URL sets its own, or every saved value is gone).
 */
export function restoreSearch(
  raw: Record<string, unknown>,
  listing: unknown,
  kind: ListingKind,
): ListingSearch | null {
  const saved = savedEntry(listing, kind);
  if (Object.keys(saved).length === 0 || listingInUrl(raw)) {
    return null;
  }
  const merged: Record<string, unknown> = { ...raw };
  for (const key of REMEMBERED_KEYS) {
    if (saved[key] !== undefined) {
      merged[key] = saved[key];
    }
  }
  const restored = parseParams(merged, kind);
  if (Object.keys(toRemembered(restored)).length === 0) {
    return null;
  }
  return toSearch(restored);
}

/**
 * `LibraryListing.window_start/3`: the first row of `letter`, or of the next
 * letter present in the listing's own order (a letter filtered out since its
 * URL was made), else the top.
 */
export function windowStart(
  offsets: Record<string, number>,
  letter: string | null,
  sort: SortKey,
): number {
  if (!letter || !LETTERS.includes(letter) || Object.keys(offsets).length === 0) {
    return 0;
  }
  const order = sort === "title_desc" ? [...LETTERS].reverse() : LETTERS;
  for (const l of order.slice(order.indexOf(letter))) {
    const offset = offsets[l];
    if (offset !== undefined) {
      return offset;
    }
  }
  return 0;
}

/** Whether anything the Clear filters button would undo is set (a letter jump is not). */
export function filtered(p: ListingParams): boolean {
  return p.q !== "" || Object.keys(toRemembered(p)).length > 0;
}
