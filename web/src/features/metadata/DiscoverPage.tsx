import { keepPreviousData, useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { type FormEvent, useEffect, useMemo, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { type User, meQuery, useMe } from "../../app/auth";
import { GridDensityToggle, useGridDensity } from "../../app/GridDensityToggle";
import { gridColumnsClass } from "../../app/gridDensity";
import { posterUrl } from "../../app/media";
import { useT } from "../../i18n";
import {
  type Category,
  type DiscoverSearch,
  LANGUAGES,
  MOVIE_CATEGORIES,
  type MediaType,
  RATINGS,
  TV_CATEGORIES,
  DEFAULT_SORT,
  effectiveCategory,
  mediaType,
  sortValues,
} from "./discoverParams";

type Item = components["schemas"]["DiscoverItem"];
type Page = components["schemas"]["DiscoverPage"];
type Ignored = components["schemas"]["IgnoredTitle"];
type T = ReturnType<typeof useT>;

const discoverKey = ["metadata", "discover"] as const;
const ignoresKey = ["metadata", "ignores"] as const;

function categoryLabel(t: T, c: Category): string {
  switch (c) {
    case "trending":
      return t("Trending");
    case "popular":
      return t("Popular");
    case "upcoming":
      return t("Upcoming");
    case "now_playing":
      return t("Now Playing");
    case "on_the_air":
      return t("On The Air");
    case "airing_today":
      return t("Airing Today");
    case "discover":
      return t("Custom");
  }
}

function sortLabel(t: T, value: string): string {
  if (value === DEFAULT_SORT) return t("Most Popular");
  if (value === "vote_average.desc") return t("Highest Rated");
  return value.endsWith(".desc") ? t("Newest First") : t("Oldest First");
}

const refOf = (item: Item) => `${item.provider}:${item.provider_id}`;
const titleOf = (item: Item) => item.title ?? item.name ?? item.original_title ?? item.original_name ?? "";
const ignoreKey = (mediaType: string, ref: string) => `${mediaType}|${ref}`;

async function fetchPage(search: DiscoverSearch, page: number): Promise<Page> {
  const { data, error } = await api.GET("/api/v1/metadata/discover", {
    params: {
      query: {
        type: mediaType(search),
        category: search.category,
        q: search.q,
        page: String(page),
        genre: search.genre?.toString(),
        language: search.language,
        year_from: search.year_from?.toString(),
        year_to: search.year_to?.toString(),
        rating: search.rating?.toString(),
        sort: search.sort,
      },
    },
  });
  if (error || !data) throw new Error("discover failed");
  return data;
}

/** `DiscoverLive.Index`: TMDB curated lists, TMDB discover and search, with library and ignore status. */
export function DiscoverPage() {
  const t = useT();
  const search = useSearch({ strict: false }) as DiscoverSearch;
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const type = mediaType(search);
  const category = effectiveCategory(search);
  const me = useMe();
  const prefs = me.data?.preferences as Record<string, unknown> | undefined;
  const [hideOwned, setHideOwned] = useState(false);
  const [showIgnored, setShowIgnored] = useState(false);
  const [prefsLoaded, setPrefsLoaded] = useState(false);
  const [density, setDensity] = useGridDensity();
  const [query, setQuery] = useState(search.q ?? "");
  const [toast, setToast] = useState<{ title: string; key: Ignored } | null>(null);
  useEffect(() => setQuery(search.q ?? ""), [search.q]);
  useEffect(() => {
    if (!prefs || prefsLoaded) return;
    setPrefsLoaded(true);
    if (typeof prefs.discover_hide_owned === "boolean") setHideOwned(prefs.discover_hide_owned);
    if (typeof prefs.discover_show_ignored === "boolean") setShowIgnored(prefs.discover_show_ignored);
  }, [prefs, prefsLoaded]);
  const savePrefs = useMutation({
    mutationFn: async (delta: Record<string, boolean>) => {
      const { data, error } = await api.PATCH("/api/v1/accounts/me/preferences", { body: delta });
      if (error || !data) throw new Error("could not save preferences", { cause: error });
      return data;
    },
    onSuccess: (merged) => {
      queryClient.setQueryData<User | null>(meQuery.queryKey, (u) =>
        u ? { ...u, preferences: merged } : u,
      );
    },
  });
  useEffect(() => {
    if (!toast) return;
    const id = setTimeout(() => setToast(null), 8000);
    return () => clearTimeout(id);
  }, [toast]);

  const go = (next: DiscoverSearch) => void navigate({ to: "/discover", search: next as never });

  const results = useInfiniteQuery({
    queryKey: [...discoverKey, search],
    queryFn: ({ pageParam }) => fetchPage(search, pageParam),
    initialPageParam: 1,
    getNextPageParam: (last) => (last.page < last.total_pages ? last.page + 1 : undefined),
    placeholderData: keepPreviousData,
  });

  const genres = useQuery({
    queryKey: ["metadata", "genres", type],
    queryFn: async () => {
      const { data } = await api.GET("/api/v1/metadata/genres", { params: { query: { type } } });
      return data ?? [];
    },
    enabled: category === "discover",
    staleTime: 24 * 3600_000,
  });

  const ignores = useQuery({
    queryKey: ignoresKey,
    queryFn: async () => (await api.GET("/api/v1/metadata/ignores")).data ?? [],
  });
  const ignoredSet = useMemo(
    () => new Set((ignores.data ?? []).map((k) => ignoreKey(k.media_type, k.ref))),
    [ignores.data],
  );

  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: ignoresKey });
    void queryClient.invalidateQueries({ queryKey: discoverKey });
  };
  const ignore = useMutation({
    mutationFn: async ({ key }: { key: Ignored; title: string }) => {
      const { error } = await api.POST("/api/v1/metadata/ignores", { body: key });
      if (error) throw new Error("ignore failed");
    },
    onSuccess: (_d, v) => {
      setToast({ title: v.title, key: v.key });
      refresh();
    },
  });
  const unignore = useMutation({
    mutationFn: async (key: Ignored) => {
      const { error } = await api.DELETE("/api/v1/metadata/ignores/{media_type}/{ref}", {
        params: { path: { media_type: key.media_type, ref: key.ref } },
      });
      if (error) throw new Error("unignore failed");
    },
    onSuccess: () => {
      setToast(null);
      refresh();
    },
  });

  // The pages repeat titles across their boundaries: keep the first sighting.
  const items = useMemo(() => {
    const seen = new Set<string>();
    const all: Item[] = [];
    for (const page of results.data?.pages ?? []) {
      for (const item of page.results) {
        const ref = refOf(item);
        if (seen.has(ref)) continue;
        seen.add(ref);
        all.push(item);
      }
    }
    return all;
  }, [results.data]);
  const isIgnored = (item: Item) => item.ignored || ignoredSet.has(ignoreKey(item.media_type, refOf(item)));
  // Search never hides ignored titles: it is how a user finds one again.
  const visible = items.filter(
    (item) =>
      !(hideOwned && item.library_item_id) && (category === "search" || showIgnored || !isIgnored(item)),
  );
  const restricted = results.data?.pages[0]?.restricted ?? false;
  const ignoredCount = ignores.data?.length ?? 0;
  const categories = type === "tv_show" ? TV_CATEGORIES : MOVIE_CATEGORIES;

  const submitSearch = (e: FormEvent) => {
    e.preventDefault();
    const q = query.trim();
    go(q ? { ...(type === "tv_show" ? { type } : {}), q } : { ...(type === "tv_show" ? { type } : {}) });
  };
  const switchType = (next: MediaType) => go(next === "tv_show" ? { type: "tv_show" } : {});
  // Fixed lists take no filters; Custom keeps them.
  const switchCategory = (next: Category) => {
    const base: DiscoverSearch = type === "tv_show" ? { type } : {};
    if (next === "trending") go(base);
    else if (next === "discover") {
      const { q: _q, ...rest } = search;
      go({ ...rest, category: "discover" });
    } else go({ ...base, category: next });
  };
  // Against the latest search, so two quick changes both land.
  const setFilter = (patch: Partial<DiscoverSearch>) =>
    void navigate({
      to: "/discover",
      search: ((prev: DiscoverSearch) => {
        const { q: _q, ...rest } = prev;
        const next: Record<string, unknown> = { ...rest, category: "discover", ...patch };
        for (const k of Object.keys(next)) if (next[k] === undefined || next[k] === "") delete next[k];
        return next;
      }) as never,
    });
  const thisYear = new Date().getFullYear();
  const years = Array.from({ length: thisYear - 1899 }, (_, i) => thisYear - i);

  return (
    <div className="space-y-5 md:space-y-6">
      <div>
        <h1 className="text-3xl font-bold">{t("Discover")}</h1>
        <p className="mt-1 text-base-content/70">
          {type === "tv_show" ? t("Find new TV shows to add to your library") : t("Find new movies to add to your library")}
        </p>
      </div>

      <div className="card bg-base-100 shadow-sm">
        <div className="card-body space-y-3 p-3 md:p-4">
          <form role="search" onSubmit={submitSearch} className="flex items-center gap-2">
            <label className="input input-bordered input-sm flex max-w-md flex-1 items-center gap-2">
              <input
                type="text"
                name="q"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={type === "tv_show" ? t("Search for a show to add") : t("Search for a movie to add")}
                aria-label={type === "tv_show" ? t("Search for a show to add") : t("Search for a movie to add")}
                className="grow"
                autoComplete="off"
              />
            </label>
            <button type="submit" className="btn btn-primary btn-sm">
              {t.pt("search", "Search")}
            </button>
          </form>

          <div className="flex flex-col gap-3 sm:flex-row sm:flex-wrap sm:items-center sm:justify-between">
            <div className="flex flex-wrap items-center gap-3">
              <div role="group" aria-label={t("Media type")} className="join">
                {(["movie", "tv_show"] as const).map((v) => (
                  <button
                    key={v}
                    type="button"
                    aria-pressed={type === v}
                    className={`btn join-item btn-sm ${type === v ? "btn-primary" : ""}`}
                    onClick={() => switchType(v)}
                  >
                    {v === "movie" ? t("Movies") : t("TV Shows")}
                  </button>
                ))}
              </div>
              <label className="flex cursor-pointer items-center gap-2">
                <input
                  type="checkbox"
                  checked={hideOwned}
                  onChange={(e) => {
                    const next = e.target.checked;
                    setHideOwned(next);
                    savePrefs.mutate({ discover_hide_owned: next });
                  }}
                  className="toggle toggle-primary toggle-sm"
                />
                <span className={`text-sm ${hideOwned ? "" : "text-base-content/50"}`}>{t("Hide in library")}</span>
              </label>
              {(ignoredCount > 0 || showIgnored) && (
                <label className="flex cursor-pointer items-center gap-2">
                  <input
                    type="checkbox"
                    checked={showIgnored}
                    onChange={(e) => {
                      const next = e.target.checked;
                      setShowIgnored(next);
                      savePrefs.mutate({ discover_show_ignored: next });
                    }}
                    className="toggle toggle-primary toggle-sm"
                  />
                  <span className={`text-sm ${showIgnored ? "" : "text-base-content/50"}`}>
                    {t("Show ignored (%{count})", { count: ignoredCount })}
                  </span>
                </label>
              )}
              <GridDensityToggle density={density} onChange={setDensity} />
            </div>

            {category === "search" ? (
              <div className="badge badge-lg gap-2">
                {t('Results for "%{query}"', { query: search.q ?? "" })}
                <button
                  type="button"
                  className="btn btn-circle btn-ghost btn-xs"
                  aria-label={t("Clear search")}
                  onClick={() => go(type === "tv_show" ? { type } : {})}
                >
                  ×
                </button>
              </div>
            ) : (
              <div role="tablist" className="tabs-box tabs tabs-sm w-fit">
                {[...categories, "discover" as const].map((c) => (
                  <button
                    key={c}
                    type="button"
                    role="tab"
                    aria-selected={category === c}
                    className={`tab ${category === c ? "tab-active" : ""}`}
                    onClick={() => switchCategory(c)}
                  >
                    {categoryLabel(t, c)}
                  </button>
                ))}
              </div>
            )}
          </div>

          {category === "discover" && (
            <form aria-label={t("Custom")} className="flex flex-wrap items-center gap-2" onSubmit={(e) => e.preventDefault()}>
              <div className="join flex-wrap">
                <select
                  aria-label={t("All Genres")}
                  className="join-item select select-bordered select-sm"
                  value={search.genre?.toString() ?? ""}
                  onChange={(e) => setFilter({ genre: e.target.value ? Number(e.target.value) : undefined })}
                >
                  <option value="">{t("All Genres")}</option>
                  {(genres.data ?? []).map((g) => (
                    <option key={g.id} value={String(g.id)}>
                      {g.name}
                    </option>
                  ))}
                </select>
                <select
                  aria-label={t("All Languages")}
                  className="join-item select select-bordered select-sm"
                  value={search.language ?? ""}
                  onChange={(e) => setFilter({ language: e.target.value || undefined })}
                >
                  <option value="">{t("All Languages")}</option>
                  {LANGUAGES.map(([code, name]) => (
                    <option key={code} value={code}>
                      {name}
                    </option>
                  ))}
                </select>
                <select
                  aria-label={t("From year")}
                  className="join-item select select-bordered select-sm"
                  value={search.year_from ?? ""}
                  onChange={(e) => setFilter({ year_from: e.target.value ? Number(e.target.value) : undefined })}
                >
                  <option value="">{t("From: any")}</option>
                  {years.map((y) => (
                    <option key={y} value={y}>
                      {t("From %{year}", { year: y })}
                    </option>
                  ))}
                </select>
                <select
                  aria-label={t("To year")}
                  className="join-item select select-bordered select-sm"
                  value={search.year_to ?? ""}
                  onChange={(e) => setFilter({ year_to: e.target.value ? Number(e.target.value) : undefined })}
                >
                  <option value="">{t("To: any")}</option>
                  {years.map((y) => (
                    <option key={y} value={y}>
                      {t("To %{year}", { year: y })}
                    </option>
                  ))}
                </select>
                <select
                  aria-label={t("Any Rating")}
                  className="join-item select select-bordered select-sm"
                  value={search.rating !== undefined ? String(Math.round(search.rating)) : ""}
                  onChange={(e) => setFilter({ rating: e.target.value ? Number(e.target.value) : undefined })}
                >
                  <option value="">{t("Any Rating")}</option>
                  {RATINGS.map((r) => (
                    <option key={r} value={r}>
                      {t("%{rating}+ Stars", { rating: r })}
                    </option>
                  ))}
                </select>
              </div>
              <select
                aria-label={t("Most Popular")}
                className="select select-bordered select-sm"
                value={search.sort ?? DEFAULT_SORT}
                onChange={(e) => setFilter({ sort: e.target.value === DEFAULT_SORT ? undefined : e.target.value })}
              >
                {sortValues(type).map((v) => (
                  <option key={v} value={v}>
                    {sortLabel(t, v)}
                  </option>
                ))}
              </select>
            </form>
          )}
        </div>
      </div>

      {results.isPending ? (
        <div className="flex justify-center py-16">
          <span className="loading loading-spinner loading-lg" aria-label={t("Loading...")} />
        </div>
      ) : results.isError && items.length === 0 ? (
        <div className="flex flex-col items-center gap-2 py-16 text-center">
          <p className="text-lg font-medium text-base-content/80">{t("Unable to load results")}</p>
          <p className="text-sm text-base-content/50">
            {t("The metadata service is temporarily unavailable. Try a curated list instead.")}
          </p>
        </div>
      ) : visible.length === 0 && restricted ? (
        <p className="py-16 text-center text-lg font-medium text-base-content/80">
          {t("Nothing here is available for your account.")}
        </p>
      ) : visible.length === 0 ? (
        <div className="flex flex-col items-center gap-1 py-16 text-center">
          <p className="text-lg font-medium text-base-content/80">{t("No results found")}</p>
          <p className="text-sm text-base-content/50">{t("Try adjusting your filters or search terms")}</p>
          {hideOwned && <p className="text-sm text-base-content/50">{t("Titles already in your library are hidden.")}</p>}
        </div>
      ) : (
        <>
          <ul aria-label={t("Discover")} className={`grid gap-4 md:gap-5 ${gridColumnsClass(density)}`}>
            {visible.map((item) => (
              <Card
                key={refOf(item)}
                item={item}
                ignored={isIgnored(item)}
                onIgnore={() =>
                  ignore.mutate({ key: { media_type: item.media_type, ref: refOf(item) }, title: titleOf(item) })
                }
                onUnignore={() => unignore.mutate({ media_type: item.media_type, ref: refOf(item) })}
              />
            ))}
          </ul>
          {results.hasNextPage && (
            <div className="flex justify-center">
              <button
                type="button"
                className="btn btn-ghost btn-sm"
                disabled={results.isFetchingNextPage}
                onClick={() => void results.fetchNextPage()}
              >
                {t("Load more")}
              </button>
            </div>
          )}
        </>
      )}

      {toast && (
        <div className="toast toast-bottom toast-center z-[60]">
          <div role="status" className="alert shadow-lg">
            <span>{toast.title ? t("Ignored %{title}", { title: toast.title }) : t("Title ignored")}</span>
            <button type="button" className="btn btn-ghost btn-sm" onClick={() => unignore.mutate(toast.key)}>
              {t("Undo")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

function Card({
  item,
  ignored,
  onIgnore,
  onUnignore,
}: {
  item: Item;
  ignored: boolean;
  onIgnore: () => void;
  onUnignore: () => void;
}) {
  const t = useT();
  const title = titleOf(item);
  const vote = item.vote_average ?? 0;
  const owned = item.library_item_id;
  return (
    <li
      aria-label={title}
      className={`group card relative h-full bg-base-100 shadow-lg ${ignored ? "[&_img]:opacity-50 [&_img]:grayscale" : ""}`}
    >
      {ignored ? (
        <span className="badge badge-neutral badge-sm absolute top-2 left-2 z-10 shadow-md">
          {t.pt("discover title state", "Ignored")}
        </span>
      ) : (
        vote > 0 && (
          <span className="badge badge-warning absolute top-2 left-2 z-10 gap-1 text-xs shadow-md">
            ★ {Math.round(vote * 10) / 10}
          </span>
        )
      )}
      {!owned && !ignored && (
        <button
          type="button"
          aria-label={t("Ignore")}
          title={t("Ignore")}
          className="btn btn-circle btn-sm absolute top-2 right-2 z-10 border-0 bg-base-100/85 shadow-md"
          onClick={onIgnore}
        >
          ⊘
        </button>
      )}
      <figure className="aspect-[2/3] overflow-hidden rounded-t-box bg-base-200">
        <img src={posterUrl(item.poster_path)} alt={title} loading="lazy" className="h-full w-full object-cover" />
      </figure>
      <div className="card-body gap-1 p-3">
        <h2 className="line-clamp-2 text-sm font-semibold">{title}</h2>
        {item.year && <p className="text-xs text-base-content/60">{item.year}</p>}
        {ignored ? (
          <button type="button" className="btn btn-sm mt-2 w-full" onClick={onUnignore}>
            {t("Unignore")}
          </button>
        ) : (
          owned && (
            <Link
              to={item.media_type === "movie" ? "/movies/$id" : "/tv/$id"}
              params={{ id: owned }}
              className="btn btn-sm mt-2 w-full"
            >
              {item.media_type === "movie" ? t("Go to Movie") : t("Go to Show")}
            </Link>
          )
        )}
      </div>
    </li>
  );
}
