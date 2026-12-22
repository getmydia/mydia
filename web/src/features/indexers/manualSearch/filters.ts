import type { ManualSearchResult } from "../api";
import type { SearchResult } from "../presentation";

/** What the filter panel narrows the results by; an empty list does not filter. */
export type ManualFilters = {
  quality: string[];
  indexer: string[];
  source: string[];
  codec: string[];
  minSeeders: number;
};

export type ListFilter = Exclude<keyof ManualFilters, "minSeeders">;

export const NO_FILTERS: ManualFilters = {
  quality: [],
  indexer: [],
  source: [],
  codec: [],
  minSeeders: 0,
};

export type SortBy = "quality" | "seeders" | "size" | "date";

export const QUALITY_OPTIONS = ["720p", "1080p", "2160p"];

/** `Mydia.Quality.Sources.all/0`, the display order. */
const SOURCES = [
  "REMUX",
  "BluRay",
  "WEB-DL",
  "WEBRip",
  "HDTV",
  "SDTV",
  "DVDRip",
  "Screener",
  "DVD",
  "Telecine",
  "Telesync",
  "CAM",
  "Workprint",
  "PDTV",
];

const CODEC_FAMILIES = ["AV1", "HEVC", "AVC", "VP9", "XviD", "DivX"];

/** `normalize_quality/1`: `4k` and `2160p` are the same choice. */
function normalizeQuality(resolution: string): string {
  const lower = resolution.toLowerCase();
  return lower === "4k" ? "2160p" : lower;
}

/** `codec_family/1`: `x265`, `H.265` and `HEVC` are one choice. */
export function codecFamily(codec: string | null | undefined): string | null {
  const lower = codec?.toLowerCase() ?? "";
  if (/265|hevc/.test(lower)) {
    return "HEVC";
  }
  if (/264|avc/.test(lower)) {
    return "AVC";
  }
  return CODEC_FAMILIES.find((family) => lower.includes(family.toLowerCase())) ?? null;
}

/** Every tracker that returned the release, the one it is named after first. */
export function sourcesOf(
  result: SearchResult,
): { indexer: string; info_url?: string | null | undefined }[] {
  return result.sources && result.sources.length > 0
    ? result.sources
    : [{ indexer: result.indexer, info_url: result.info_url }];
}

/** The values one release offers a filter; none when its name carries no such token. */
function valuesOf(result: SearchResult, filter: ListFilter): string[] {
  switch (filter) {
    case "quality":
      return result.quality?.resolution ? [normalizeQuality(result.quality.resolution)] : [];
    case "source":
      return result.quality?.source ? [result.quality.source] : [];
    case "codec": {
      const family = codecFamily(result.quality?.codec);
      return family ? [family] : [];
    }
    case "indexer":
      return sourcesOf(result).map((source) => source.indexer);
  }
}

const LIST_FILTERS: ListFilter[] = ["quality", "source", "codec", "indexer"];

/**
 * `filter_search_results/2`: a list filter keeps a release matching any of its
 * values, and the filters combine with AND. Usenet releases have no seeders and
 * pass the seeder minimum.
 */
export function filterRows(
  rows: ManualSearchResult[],
  filters: ManualFilters,
): ManualSearchResult[] {
  return rows.filter(({ result }) => {
    if (
      filters.minSeeders > 0 &&
      result.seeders !== null &&
      result.seeders !== undefined &&
      result.seeders < filters.minSeeders
    ) {
      return false;
    }
    return LIST_FILTERS.every(
      (filter) =>
        filters[filter].length === 0 ||
        valuesOf(result, filter).some((value) => filters[filter].includes(value)),
    );
  });
}

export type FilterOptions = {
  sources: string[];
  codecs: string[];
  indexers: { name: string; count: number }[];
};

/**
 * `filter_options/2`: only values the unfiltered results hold, so a choice never
 * matches nothing, plus the selected ones, so each can still be cleared.
 */
export function filterOptions(rows: ManualSearchResult[], filters: ManualFilters): FilterOptions {
  const present = (filter: ListFilter, known: string[]) => {
    const values = new Set([
      ...rows.flatMap(({ result }) => valuesOf(result, filter)),
      ...filters[filter],
    ]);
    return known.filter((value) => values.has(value));
  };
  const counts = new Map<string, number>(filters.indexer.map((name) => [name, 0]));
  for (const { result } of rows) {
    for (const name of valuesOf(result, "indexer")) {
      counts.set(name, (counts.get(name) ?? 0) + 1);
    }
  }
  return {
    sources: present("source", SOURCES),
    codecs: present("codec", CODEC_FAMILIES),
    indexers: [...counts]
      .map(([name, count]) => ({ name, count }))
      .sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase())),
  };
}

/**
 * The best-score order is the server's own ranking: it puts releases outside the
 * profile's limits last and weighs language before score, which the score alone
 * does not show.
 */
export function sortRows(rows: ManualSearchResult[], sortBy: SortBy): ManualSearchResult[] {
  const time = (iso: string | null | undefined) => (iso ? Date.parse(iso) || 0 : 0);
  const compare: Record<SortBy, (a: ManualSearchResult, b: ManualSearchResult) => number> = {
    quality: (a, b) => a.stream_position - b.stream_position,
    size: (a, b) => b.result.size - a.result.size,
    // A release without a count (Usenet) comes after every counted one.
    seeders: (a, b) => (b.result.seeders ?? -1) - (a.result.seeders ?? -1),
    date: (a, b) => time(b.result.published_at) - time(a.result.published_at),
  };
  return [...rows].sort(compare[sortBy]);
}
