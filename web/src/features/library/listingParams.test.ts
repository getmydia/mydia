import { describe, expect, test } from "vitest";
import {
  DEFAULT_PARAMS,
  parseParams,
  restoreSearch,
  sortOptions,
  toRemembered,
  toSearch,
  windowStart,
} from "./listingParams";

describe("listing params", () => {
  test("parses_and_serializes_params_omitting_defaults", () => {
    // Defaults parse from nothing and serialize to nothing (a bare path).
    expect(parseParams({}, "movies")).toEqual(DEFAULT_PARAMS);
    expect(toSearch(DEFAULT_PARAMS)).toEqual({});

    const p = parseParams(
      {
        q: "matrix",
        library: "00000000-0000-4000-8000-0000000000c1",
        progress: "partial",
        monitored: "false",
        quality: "2160p",
        sort: "year_desc",
        letter: "M",
        shown: "120",
      },
      "tv",
    );
    expect(p).toEqual({
      q: "matrix",
      library: "00000000-0000-4000-8000-0000000000c1",
      progress: "partial",
      monitored: false,
      quality: "2160p",
      sort: "year_desc",
      letter: "m",
      shown: 120,
    });
    expect(toSearch(p)).toEqual({
      q: "matrix",
      library: "00000000-0000-4000-8000-0000000000c1",
      progress: "partial",
      monitored: false,
      quality: "2160p",
      sort: "year_desc",
      letter: "m",
      shown: 120,
    });
    // The router hands booleans and numbers over already parsed.
    expect(parseParams({ monitored: true, shown: 70, q: 2020 }, "movies")).toMatchObject({
      monitored: true,
      shown: 70,
      q: "2020",
    });

    // Unrecognised values fall back to their defaults; `shown` is clamped.
    const bad = parseParams(
      {
        progress: "tba",
        monitored: "maybe",
        quality: "480p",
        sort: "random",
        letter: "ab",
        shown: "5000",
      },
      "tv",
    );
    expect(bad).toEqual({ ...DEFAULT_PARAMS, shown: 1000 });
    expect(parseParams({ shown: "10" }, "tv").shown).toBe(50);
    expect(parseParams({ shown: "12x" }, "tv").shown).toBe(50);
    expect(toSearch({ ...DEFAULT_PARAMS, sort: "title_asc", shown: 50, q: "" })).toEqual({});

    // Only the sort and filters are remembered, as string pairs.
    expect(toRemembered(p)).toEqual({
      library: "00000000-0000-4000-8000-0000000000c1",
      progress: "partial",
      monitored: "false",
      quality: "2160p",
      sort: "year_desc",
    });
    expect(toRemembered(DEFAULT_PARAMS)).toEqual({});
  });

  test("restores_saved_filters_when_url_empty", () => {
    const saved = {
      movies: { sort: "year_desc", quality: "1080p" },
      tv_shows: { sort: "next_aired_asc" },
    };
    // Nothing remembered in the URL: the saved pairs come back, the search stays.
    expect(restoreSearch({ q: "x" }, saved, "movies")).toEqual({
      q: "x",
      sort: "year_desc",
      quality: "1080p",
    });
    expect(restoreSearch({}, saved, "tv")).toEqual({ sort: "next_aired_asc" });
    // A URL that sets any remembered key wins outright.
    expect(restoreSearch({ monitored: "true" }, saved, "movies")).toBeNull();
    // Nothing saved, a malformed entry, or only values that no longer parse.
    expect(restoreSearch({}, {}, "movies")).toBeNull();
    expect(restoreSearch({}, { movies: { sort: 3 } }, "movies")).toBeNull();
    expect(restoreSearch({}, { movies: { sort: "gone_key" } }, "movies")).toBeNull();
    expect(restoreSearch({}, "junk", "movies")).toBeNull();
  });

  test("tv_only_sort_keys_hidden_on_movies", () => {
    const movieKeys = sortOptions("movies").flatMap((g) => g.options.map((o) => o.value));
    const tvKeys = sortOptions("tv").flatMap((g) => g.options.map((o) => o.value));
    const tvOnly = [
      "last_aired_desc",
      "last_aired_asc",
      "next_aired_asc",
      "next_aired_desc",
      "episode_count_desc",
      "episode_count_asc",
    ];
    expect(movieKeys).toHaveLength(10);
    for (const key of tvOnly) {
      expect(movieKeys).not.toContain(key);
      expect(tvKeys).toContain(key);
    }
    // A TV-only key in a movies URL falls back to the default sort.
    expect(parseParams({ sort: "next_aired_asc" }, "movies").sort).toBe("title_asc");
    expect(parseParams({ sort: "next_aired_asc" }, "tv").sort).toBe("next_aired_asc");
  });

  test("letter_jump_falls_back_to_the_next_letter_present", () => {
    const offsets = { "#": 0, b: 3, m: 10 };
    expect(windowStart(offsets, "m", "title_asc")).toBe(10);
    expect(windowStart(offsets, "c", "title_asc")).toBe(10);
    expect(windowStart(offsets, "z", "title_asc")).toBe(0);
    // Descending titles run z..a then #.
    expect(windowStart({ m: 0, b: 7, "#": 9 }, "k", "title_desc")).toBe(7);
    expect(windowStart({}, "m", "year_desc")).toBe(0);
    expect(windowStart(offsets, null, "title_asc")).toBe(0);
  });
});
