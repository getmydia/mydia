/**
 * The `/discover` URL search (`DiscoverLive.UrlParams`): every value is
 * user-typed, so anything unexpected falls back to its default, and defaults
 * are left out of the URL.
 */

export type MediaType = "movie" | "tv_show";
export type Category = "trending" | "popular" | "upcoming" | "now_playing" | "on_the_air" | "airing_today" | "discover";

export type DiscoverSearch = {
  type?: "tv_show";
  category?: Exclude<Category, "trending">;
  q?: string;
  /** One genre id is a number (so the router writes `genre=28`, not `genre="28"`); several are `28,12`. */
  genre?: string | number;
  language?: string;
  year_from?: number;
  year_to?: number;
  rating?: number;
  sort?: string;
};

export const MOVIE_CATEGORIES: Category[] = ["trending", "popular", "upcoming", "now_playing"];
export const TV_CATEGORIES: Category[] = ["trending", "popular", "on_the_air", "airing_today"];

/** `MydiaWeb.Languages.all/0`, in menu order (English names, as Elixir). */
export const LANGUAGES: [string, string][] = [
  ["en", "English"],
  ["ja", "Japanese"],
  ["ko", "Korean"],
  ["es", "Spanish"],
  ["fr", "French"],
  ["de", "German"],
  ["it", "Italian"],
  ["pt", "Portuguese"],
  ["zh", "Chinese"],
  ["hi", "Hindi"],
  ["ru", "Russian"],
  ["ar", "Arabic"],
  ["th", "Thai"],
  ["tr", "Turkish"],
  ["pl", "Polish"],
  ["nl", "Dutch"],
  ["sv", "Swedish"],
  ["da", "Danish"],
  ["no", "Norwegian"],
  ["fi", "Finnish"],
];

export const RATINGS = [9, 8, 7, 6, 5];

export const DEFAULT_SORT = "popularity.desc";

/** `Messages.sort_options/1`: TMDB's TV discover sorts by `first_air_date`. */
export function sortValues(type: MediaType): string[] {
  const date = type === "tv_show" ? "first_air_date" : "primary_release_date";
  return [DEFAULT_SORT, "vote_average.desc", `${date}.desc`, `${date}.asc`];
}

const categories = (type: MediaType) => (type === "tv_show" ? TV_CATEGORIES : MOVIE_CATEGORIES);

function text(v: unknown): string | undefined {
  if (typeof v === "number") return String(v);
  if (typeof v !== "string") return undefined;
  const s = v.trim();
  return s === "" ? undefined : s;
}

function year(v: unknown): number | undefined {
  const s = text(v);
  if (!s || !/^\d+$/.test(s)) return undefined;
  const n = Number(s);
  return n >= 1900 && n < 2100 ? n : undefined;
}

/** Normalises a raw search; unknown values are dropped, a reversed year range is swapped. */
export function discoverSearch(raw: Record<string, unknown>): DiscoverSearch {
  const type: MediaType = raw.type === "tv_show" ? "tv_show" : "movie";
  const out: DiscoverSearch = {};
  if (type === "tv_show") out.type = "tv_show";
  const category = text(raw.category);
  if (category && category !== "trending" && (category === "discover" || categories(type).includes(category as Category)))
    out.category = category as DiscoverSearch["category"];
  const q = text(raw.q);
  if (q) out.q = q;
  const genre = text(raw.genre)
    ?.split(",")
    .map((g) => g.trim())
    .filter((g) => g !== "")
    .join(",");
  if (genre) out.genre = /^\d+$/.test(genre) ? Number(genre) : genre;
  const language = text(raw.language);
  if (language) out.language = language;
  let from = year(raw.year_from);
  let to = year(raw.year_to);
  if (from !== undefined && to !== undefined && from > to) [from, to] = [to, from];
  if (from !== undefined) out.year_from = from;
  if (to !== undefined) out.year_to = to;
  const rating = Number(text(raw.rating));
  if (text(raw.rating) && Number.isFinite(rating) && rating >= 0 && rating <= 10) out.rating = rating;
  const sort = text(raw.sort);
  if (sort && sort !== DEFAULT_SORT && sortValues(type).includes(sort)) out.sort = sort;
  return out;
}

export const mediaType = (s: DiscoverSearch): MediaType => s.type ?? "movie";

/** Any filter set makes the page TMDB discover ("Custom"). */
export const filtersActive = (s: DiscoverSearch) =>
  s.genre !== undefined ||
  s.language !== undefined ||
  s.year_from !== undefined ||
  s.year_to !== undefined ||
  s.rating !== undefined;

/** The category shown: search, discover when filtered, else the tab. */
export function effectiveCategory(s: DiscoverSearch): Category | "search" {
  if (s.q) return "search";
  if (filtersActive(s) || s.category === "discover") return "discover";
  return s.category ?? "trending";
}
