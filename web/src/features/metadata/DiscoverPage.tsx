import {
  useInfiniteQuery,
  useMutation,
  useQueries,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { type FormEvent, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { meQuery, type User, useMe } from "../../app/auth";
import { useGridDensity } from "../../app/GridDensityToggle";
import { gridColumnsClass } from "../../app/gridDensity";
import { flash as toastFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { HeroIcon } from "../collections/heroIcons";
import { SegmentedControl } from "../collections/SegmentedControl";
import { AddConfigModal } from "./AddConfigModal";
import { countryFlag, countryName, validCountry } from "./countries";
import {
  DiscoverDetailModal,
  GridSkeleton,
  type Item,
  type ItemActionsConfig,
  LoadMoreSentinel,
  PeopleResults,
  refOf,
  TitleCard,
  titleOf,
} from "./DiscoverParts";
import {
  type Category,
  DEFAULT_SORT,
  type DiscoverSearch,
  defaultSourceSort,
  effectiveCategory,
  isPeople,
  LANGUAGES,
  type MediaType,
  MOVIE_CATEGORIES,
  mediaType,
  RATINGS,
  sortValues,
  TV_CATEGORIES,
} from "./discoverParams";
import {
  type AddMediaConfig,
  addMedia,
  itemKey,
  requestStatusKey,
  submitRequest,
} from "./libraryApi";
import {
  CountrySettings,
  RegionalRows,
  type Service,
  savedServices,
  sourceLabel,
  sourcesFor,
} from "./regional";

type Page = components["schemas"]["DiscoverPage"];
type Ignored = components["schemas"]["IgnoredTitle"];
type T = ReturnType<typeof useT>;

const discoverKey = ["metadata", "discover"] as const;
const ignoresKey = ["metadata", "ignores"] as const;

// `DiscoverLive.Index`'s @page_size, @max_auto_advance and
// @max_auto_advance_restricted.
const PAGE_SIZE = 20;
const MAX_AUTO_ADVANCE = 3;
const MAX_AUTO_ADVANCE_RESTRICTED = 8;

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
    case "home":
    case "discover":
      return t("Custom");
  }
}

function sortLabel(t: T, value: string): string {
  if (value === DEFAULT_SORT) {
    return t("Most Popular");
  }
  if (value === "vote_average.desc") {
    return t("Highest Rated");
  }
  return value.endsWith(".desc") ? t("Newest First") : t("Oldest First");
}

const ignoreKey = (mediaType: string, ref: string) => `${mediaType}|${ref}`;

function subtitle(t: T, type: MediaType): string {
  if (type === "tv_show") {
    return t("Find new TV shows to add to your library");
  }
  if (type === "person") {
    return t("Find people and the titles they appear in");
  }
  return t("Find new movies to add to your library");
}

function placeholder(t: T, type: MediaType): string {
  if (type === "tv_show") {
    return t("Search for a show to add");
  }
  if (type === "person") {
    return t("Search people");
  }
  return t("Search for a movie to add");
}

/** `DiscoverLive`'s add failure flashes (`MediaAddHelpers` / `Authorization`). */
function addErrorMessage(t: T, code: string, message: string): string {
  switch (code) {
    case "forbidden":
      return t("You do not have permission to add media items");
    case "restricted":
      return t("This title is outside what your account is allowed to access.");
    case "metadata":
      return t("Failed to fetch metadata: %{reason}", { reason: message });
    case "invalid":
      return t("Failed to add: %{errors}", { errors: message });
    default:
      return t("Could not add that item");
  }
}

/** `DiscoverLive.Messages.request_error_message/1` over the REST error body. */
function requestErrorMessage(
  t: T,
  status: number,
  code: string | undefined,
  message: string | undefined,
): string {
  const text = (message ?? "").toLowerCase();
  if (status === 409) {
    if (text.includes("already in the library")) {
      return t("That title is already in the library.");
    }
    if (text.includes("already pending") || text.includes("already been requested")) {
      return t("Someone has already requested that title.");
    }
    return t("Could not submit the request. Please try again.");
  }
  if (status === 403) {
    if (text.includes("outside what your account is allowed")) {
      return t("This title is outside what your account is allowed to access.");
    }
    return t("You do not have permission to request media");
  }
  if (status === 422 || code === "invalid") {
    return t("Could not submit the request: %{errors}", { errors: message ?? "" });
  }
  return t("Could not submit the request. Please try again.");
}

async function fetchPage(
  search: DiscoverSearch,
  page: number,
  country: string | null,
  category: Category | "search",
): Promise<Page> {
  const home = category === "home" && country !== null && search.source !== undefined;
  const { data, error } = await api.GET("/api/v1/metadata/discover", {
    params: {
      query: {
        type: mediaType(search),
        category: category === "search" || category === "trending" ? undefined : category,
        q: search.q,
        page: String(page),
        genre: search.genre?.toString(),
        language: search.language,
        year_from: search.year_from?.toString(),
        year_to: search.year_to?.toString(),
        rating: search.rating?.toString(),
        sort: search.sort,
        ...(home ? { country: country ?? undefined, source: search.source } : {}),
      },
    },
  });
  if (error || !data) {
    throw new Error("discover failed");
  }
  return data;
}

/** `DiscoverLive.Index`: TMDB curated lists, TMDB discover and search, people, and the country tab. */
export function DiscoverPage() {
  const t = useT();
  const search = useSearch({ strict: false }) as DiscoverSearch;
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const type = mediaType(search);
  const people = isPeople(search);
  const shownType: MediaType = people ? "person" : type;
  const me = useMe();
  const prefs = me.data?.preferences as Record<string, unknown> | undefined;
  const homeCountry = validCountry(prefs?.discover_home_country)
    ? (prefs?.discover_home_country as string)
    : null;
  const services = useMemo(
    () => savedServices(prefs?.discover_streaming_services),
    [prefs?.discover_streaming_services],
  );
  const category = effectiveCategory(search, homeCountry);
  const sources = useMemo(
    () => sourcesFor(homeCountry, services, type),
    [homeCountry, services, type],
  );
  const source = category === "home" ? sources.find((s) => s.param === search.source) : undefined;
  const landing = category === "home" && !source && !search.q;
  const [hideOwned, setHideOwned] = useState(false);
  const [showIgnored, setShowIgnored] = useState(false);
  const [prefsLoaded, setPrefsLoaded] = useState(false);
  const [density, setDensity] = useGridDensity();
  const [query, setQuery] = useState(search.q ?? "");
  const [toast, setToast] = useState<{ title: string; key: Ignored } | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [flash, setFlash] = useState<string | null>(null);
  const [selected, setSelected] = useState<Item | null>(null);
  const [addConfigFor, setAddConfigFor] = useState<{
    item: Item;
    mediaType: "movie" | "tv_show";
  } | null>(null);
  const [addingKeys, setAddingKeys] = useState<Set<string>>(new Set());
  const [requestingKeys, setRequestingKeys] = useState<Set<string>>(new Set());
  const [requestedKeys, setRequestedKeys] = useState<Set<string>>(new Set());
  const [addedOverrides, setAddedOverrides] = useState<Record<string, string>>({});
  const role = me.data?.role;
  useEffect(() => {
    document.title = `${t("Discover")} · Mydia`;
  }, [t]);
  useEffect(() => setQuery(search.q ?? ""), [search.q]);
  useEffect(() => {
    if (!prefs || prefsLoaded) {
      return;
    }
    setPrefsLoaded(true);
    if (typeof prefs.discover_hide_owned === "boolean") {
      setHideOwned(prefs.discover_hide_owned);
    }
    if (typeof prefs.discover_show_ignored === "boolean") {
      setShowIgnored(prefs.discover_show_ignored);
    }
  }, [prefs, prefsLoaded]);
  const savePrefs = useMutation({
    mutationFn: async (delta: Record<string, unknown>) => {
      const { data, error } = await api.PATCH("/api/v1/accounts/me/preferences", { body: delta });
      if (error || !data) {
        throw new Error("could not save preferences", { cause: error });
      }
      return data;
    },
    onSuccess: (merged) => {
      queryClient.setQueryData<User | null>(meQuery.queryKey, (u) =>
        u ? { ...u, preferences: merged } : u,
      );
    },
  });
  useEffect(() => {
    if (!toast) {
      return;
    }
    const id = setTimeout(() => setToast(null), 8000);
    return () => clearTimeout(id);
  }, [toast]);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") {
        return;
      }
      if (addConfigFor) {
        setAddConfigFor(null);
        return;
      }
      if (selected) {
        setSelected(null);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [addConfigFor, selected]);

  const go = (next: DiscoverSearch) => void navigate({ to: "/discover", search: next as never });

  const results = useInfiniteQuery({
    queryKey: [...discoverKey, search, homeCountry],
    queryFn: ({ pageParam }) => fetchPage(search, pageParam, homeCountry, category),
    initialPageParam: 1,
    getNextPageParam: (last) => (last.page < last.total_pages ? last.page + 1 : undefined),
    enabled: !people && !landing,
  });

  const peopleResults = useInfiniteQuery({
    queryKey: ["metadata", "people", search.q ?? ""],
    queryFn: async ({ pageParam }) => {
      const { data, error } = await api.GET("/api/v1/metadata/people", {
        params: { query: { q: search.q, page: String(pageParam) } },
      });
      if (error || !data) {
        throw new Error("people failed");
      }
      return data;
    },
    initialPageParam: 1,
    getNextPageParam: (last) => (last.page < last.total_pages ? last.page + 1 : undefined),
    enabled: people,
  });
  // The popular ranking shifts between requests: a repeat is dropped.
  const peopleList = useMemo(() => {
    const seen = new Set<number>();
    return (peopleResults.data?.pages ?? [])
      .flatMap((p) => p.results)
      .filter((p) => !seen.has(p.tmdb_id) && seen.add(p.tmdb_id));
  }, [peopleResults.data]);

  const rowQueries = useQueries({
    queries: sources.map((s) => ({
      queryKey: [...discoverKey, "row", type, homeCountry, s.param],
      enabled: landing && !people,
      queryFn: async (): Promise<Page> => {
        const { data, error } = await api.GET("/api/v1/metadata/discover", {
          params: {
            query: { type, category: "home", source: s.param, country: homeCountry ?? undefined },
          },
        });
        if (error || !data) {
          throw new Error("row failed");
        }
        return data;
      },
    })),
  });

  const genres = useQuery({
    queryKey: ["metadata", "genres", type],
    queryFn: async () => {
      const { data } = await api.GET("/api/v1/metadata/genres", { params: { query: { type } } });
      return data ?? [];
    },
    enabled: !people && (category === "discover" || (category === "home" && !!source)),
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
  const myRequests = useQuery({
    queryKey: ["requests", "me", "discover"],
    enabled: role === "guest",
    retry: false,
    queryFn: async () => {
      const { data, response } = await api.GET("/api/v1/requests/me");
      if (!response.ok) {
        return [];
      }
      return data ?? [];
    },
  });
  const requestedSet = useMemo(() => {
    const keys = new Set<string>(requestedKeys);
    for (const request of myRequests.data ?? []) {
      if (request.status !== "pending" && request.status !== "approved") {
        continue;
      }
      const key = requestStatusKey(request);
      if (key) {
        keys.add(key);
      }
    }
    return keys;
  }, [myRequests.data, requestedKeys]);
  const detailQuery = useQuery({
    queryKey: [
      "metadata",
      "details",
      selected?.provider ?? "",
      selected?.provider_id ?? "",
      selected?.media_type ?? "",
    ],
    enabled: !!selected,
    retry: false,
    queryFn: async () => {
      if (!selected) {
        return null;
      }
      const { data, error } = await api.GET("/api/v1/metadata/details/{ref}", {
        params: { path: { ref: refOf(selected) }, query: { type: selected.media_type } },
      });
      if (error || !data) {
        throw new Error("details failed", { cause: error });
      }
      return data;
    },
  });

  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: ignoresKey });
    void queryClient.invalidateQueries({ queryKey: discoverKey });
  };
  const ignore = useMutation({
    mutationFn: async ({ key }: { key: Ignored; title: string }) => {
      const { error } = await api.POST("/api/v1/metadata/ignores", { body: key });
      if (error) {
        throw new Error("ignore failed");
      }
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
      if (error) {
        throw new Error("unignore failed");
      }
    },
    onSuccess: () => {
      setToast(null);
      refresh();
    },
  });
  const ignoreItem = (item: Item) =>
    ignore.mutate({ key: { media_type: item.media_type, ref: refOf(item) }, title: titleOf(item) });
  const unignoreItem = (item: Item) =>
    unignore.mutate({ media_type: item.media_type, ref: refOf(item) });

  /** Flips every cached Discover page and the open modal to owned (`update_library_status_map/2`). */
  const markAdded = (source: Item, mediaId: string | undefined) => {
    if (!mediaId) {
      return;
    }
    setAddedOverrides((prev) => ({ ...prev, [itemKey(source)]: mediaId }));
    queryClient.setQueriesData({ queryKey: discoverKey }, (data: unknown) => {
      if (!data || typeof data !== "object") {
        return data;
      }
      const page = data as { results?: unknown };
      if (!Array.isArray(page.results)) {
        return data;
      }
      let changed = false;
      const results = page.results.map((entry) => {
        const candidate = entry as Item;
        if (
          candidate.provider === source.provider &&
          candidate.provider_id === source.provider_id &&
          candidate.media_type === source.media_type
        ) {
          changed = true;
          return { ...candidate, library_item_id: mediaId };
        }
        return entry;
      });
      return changed ? { ...(data as object), results } : data;
    });
    setSelected((current) =>
      current && itemKey(current) === itemKey(source)
        ? { ...current, library_item_id: mediaId }
        : current,
    );
  };

  const addMutation = useMutation({
    mutationFn: ({ item, config }: { item: Item; config?: AddMediaConfig }) =>
      addMedia(item, config),
    onMutate: ({ item }) => {
      setAddingKeys((prev) => new Set(prev).add(itemKey(item)));
    },
    onSuccess: (result, { item }) => {
      if (result.kind === "error") {
        toastFlash("error", addErrorMessage(t, result.code, result.message));
        return;
      }
      const title = result.media?.title || titleOf(item);
      markAdded(item, result.media?.id);
      if (result.kind === "already") {
        toastFlash("info", t("%{title} is already in your library", { title }));
      } else if (item.media_type === "tv_show") {
        toastFlash(
          "info",
          t("%{title} has been added. Episodes are being fetched in the background.", { title }),
        );
      } else {
        toastFlash("info", t("%{title} has been added to your library", { title }));
      }
      void queryClient.invalidateQueries({ queryKey: discoverKey });
      void queryClient.invalidateQueries({ queryKey: ignoresKey });
      void queryClient.invalidateQueries({ queryKey: ["requests"] });
    },
    onSettled: (_data, _error, vars) => {
      setAddingKeys((prev) => {
        const next = new Set(prev);
        next.delete(itemKey(vars.item));
        return next;
      });
    },
  });

  const requestMutation = useMutation({
    mutationFn: (item: Item) => submitRequest(item),
    onMutate: (item) => {
      setRequestingKeys((prev) => new Set(prev).add(itemKey(item)));
    },
    onSuccess: (outcome, item) => {
      if (outcome.ok) {
        setRequestedKeys((prev) => new Set(prev).add(itemKey(item)));
        toastFlash(
          "info",
          t("%{title} requested. An admin will review it soon.", {
            title: outcome.title || titleOf(item),
          }),
        );
        void queryClient.invalidateQueries({ queryKey: ["requests"] });
      } else {
        toastFlash("error", requestErrorMessage(t, outcome.status, outcome.code, outcome.message));
      }
    },
    onSettled: (_data, _error, item) => {
      setRequestingKeys((prev) => {
        const next = new Set(prev);
        next.delete(itemKey(item));
        return next;
      });
    },
  });

  const actions: ItemActionsConfig = {
    role,
    isAdding: (item) => addingKeys.has(itemKey(item)),
    isRequesting: (item) => requestingKeys.has(itemKey(item)),
    isRequested: (item) => requestedSet.has(itemKey(item)),
    onAdd: (item) => addMutation.mutate({ item }),
    onAddConfig: (item) =>
      setAddConfigFor({ item, mediaType: item.media_type === "tv_show" ? "tv_show" : "movie" }),
    onRequest: (item) => requestMutation.mutate(item),
  };

  // The pages repeat titles across their boundaries: keep the first sighting.
  const applyAdded = (item: Item): Item => {
    const mediaId = addedOverrides[itemKey(item)];
    return item.library_item_id || !mediaId ? item : { ...item, library_item_id: mediaId };
  };
  const items = useMemo(() => {
    const seen = new Set<string>();
    const all: Item[] = [];
    for (const page of results.data?.pages ?? []) {
      for (const item of page.results) {
        const ref = refOf(item);
        if (seen.has(ref)) {
          continue;
        }
        seen.add(ref);
        const mediaId = addedOverrides[itemKey(item)];
        all.push(item.library_item_id || !mediaId ? item : { ...item, library_item_id: mediaId });
      }
    }
    return all;
  }, [results.data, addedOverrides]);
  const isIgnored = (item: Item) =>
    item.ignored || ignoredSet.has(ignoreKey(item.media_type, refOf(item)));
  // Search never hides ignored titles: it is how a user finds one again.
  const hidden = (item: Item) =>
    (hideOwned && !!item.library_item_id) ||
    (category !== "search" && !showIgnored && isIgnored(item));
  const visible = items.filter((item) => !hidden(item));
  const restricted = results.data?.pages[0]?.restricted ?? false;
  const ignoredCount = ignores.data?.length ?? 0;

  // `maybe_auto_advance/3`: hiding owned or ignored titles (or a restriction)
  // can leave a page short or empty, so keep fetching until the grid holds a
  // page worth of visible titles, bounded so a fully hidden category cannot
  // spin. A filter change or a new query restarts the chain at zero advances.
  const hidingIgnored =
    category !== "search" &&
    !showIgnored &&
    (ignoredCount > 0 || items.some((item) => item.ignored));
  const refill = hideOwned || hidingIgnored || restricted;
  const ignoredKeys = (ignores.data ?? [])
    .map((key) => ignoreKey(key.media_type, key.ref))
    .sort()
    .join(",");
  const chainKey = [
    JSON.stringify(search),
    homeCountry ?? "",
    hideOwned,
    showIgnored,
    ignoredKeys,
  ].join("|");
  const chain = useRef({
    key: "",
    advances: 0,
    target: PAGE_SIZE,
    pending: null as { data: unknown } | null,
  });
  const resultsData = results.data;
  const fetchingMore = results.isFetchingNextPage;
  const loadFailed = results.isError;
  const hasMore = results.hasNextPage;
  const fetchNextPage = results.fetchNextPage;
  useEffect(() => {
    if (people || landing) {
      return;
    }
    const state = chain.current;
    if (state.key !== chainKey) {
      state.key = chainKey;
      state.advances = 0;
      state.target = PAGE_SIZE;
      state.pending = null;
    }
    if (!resultsData || resultsData.pages.length === 0) {
      return;
    }
    // Wait for the page we requested to land before deciding again. A failed
    // page keeps hasMore and the data as they were; advancing would only
    // re-request it, so wait for Retry.
    if (state.pending) {
      if (fetchingMore || resultsData === state.pending.data) {
        return;
      }
      state.pending = null;
    }
    const cap = restricted ? MAX_AUTO_ADVANCE_RESTRICTED : MAX_AUTO_ADVANCE;
    if (
      !refill ||
      fetchingMore ||
      loadFailed ||
      state.advances >= cap ||
      visible.length >= state.target ||
      !hasMore
    ) {
      return;
    }
    state.advances += 1;
    state.pending = { data: resultsData };
    void fetchNextPage();
  }, [
    chainKey,
    fetchNextPage,
    fetchingMore,
    hasMore,
    landing,
    loadFailed,
    people,
    refill,
    restricted,
    resultsData,
    visible.length,
  ]);

  // A "Load more" click aims for a full page on top of what is already shown,
  // so it always buys roughly a page of new titles however many turn out to be
  // hidden (`handle_event("load_more", ...)`).
  const loadMore = () => {
    if (results.isFetchingNextPage || !results.hasNextPage) {
      return;
    }
    chain.current.key = chainKey;
    chain.current.advances = 0;
    chain.current.target = visible.length + PAGE_SIZE;
    chain.current.pending = results.data ? { data: results.data } : null;
    void results.fetchNextPage();
  };

  const categories = type === "tv_show" ? TV_CATEGORIES : MOVIE_CATEGORIES;
  const columns = gridColumnsClass(density);
  const selectedItem = selected ? applyAdded(selected) : null;

  const rows = Object.fromEntries(
    sources.map((s, i) => {
      const q = rowQueries[i];
      const status = q?.isError ? "error" : q?.data ? "ok" : "loading";
      return [s.param, { status, items: (q?.data?.results ?? []).map(applyAdded) }] as const;
    }),
  );

  const baseSearch = (next: MediaType): DiscoverSearch => (next === "movie" ? {} : { type: next });
  const submitSearch = (e: FormEvent) => {
    e.preventDefault();
    const q = query.trim();
    go(q ? { ...baseSearch(shownType), q } : baseSearch(shownType));
  };
  const switchType = (next: MediaType) => go(baseSearch(next));
  // Fixed lists take no filters; Custom and the country tab keep them.
  const switchCategory = (next: Category) => {
    const base = baseSearch(type);
    if (next === "trending") {
      go(base);
    } else if (next === "discover" || next === "home") {
      const { q: _q, source: _source, category: _category, ...rest } = search;
      go({ ...rest, category: next });
    } else {
      go({ ...base, category: next });
    }
  };
  // Against the latest search, so two quick changes both land.
  const setFilter = (patch: Partial<DiscoverSearch>) =>
    void navigate({
      to: "/discover",
      search: ((prev: DiscoverSearch) => {
        const { q: _q, ...rest } = prev;
        const next: Record<string, unknown> = {
          ...rest,
          category: rest.category === "home" ? "home" : "discover",
          ...patch,
        };
        for (const k of Object.keys(next)) {
          if (next[k] === undefined || next[k] === "") {
            delete next[k];
          }
        }
        return next;
      }) as never,
    });
  const thisYear = new Date().getFullYear();
  const years = Array.from({ length: thisYear - 1899 }, (_, i) => thisYear - i);
  const sourceSort = defaultSourceSort(search.source, type);
  const showFilters = !people && (category === "discover" || (category === "home" && !!source));

  const saveCountry = async (country: string | null, picked: Service[]) => {
    try {
      await savePrefs.mutateAsync({
        discover_home_country: country,
        discover_streaming_services: country ? picked : [],
      });
    } catch {
      setFlash(t("Could not save your country settings"));
      return;
    }
    setSettingsOpen(false);
    if (country) {
      go({ ...baseSearch(shownType), category: "home" } as DiscoverSearch);
    } else if (search.category === "home") {
      go(baseSearch(shownType));
    }
  };

  return (
    <div id="discover-page" className="space-y-5 md:space-y-6">
      {flash && (
        <div role="alert" className="alert alert-error">
          <span>{flash}</span>
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => setFlash(null)}>
            {t("close")}
          </button>
        </div>
      )}
      <div>
        <h1 className="text-3xl font-bold">{t("Discover")}</h1>
        <p className="mt-1 text-base-content/70">{subtitle(t, shownType)}</p>
      </div>

      <div className="card bg-base-100 shadow-sm">
        <div className="card-body space-y-3 p-3 md:p-4">
          <form
            id="discover-search-form"
            onSubmit={submitSearch}
            className="flex items-center gap-2"
          >
            <label className="input input-bordered input-sm flex max-w-md flex-1 items-center gap-2">
              <HeroIcon name="magnifying-glass" className="h-4 w-4 opacity-60" />
              <input
                id="discover-search-input"
                type="text"
                name="q"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={placeholder(t, shownType)}
                aria-label={placeholder(t, shownType)}
                className="grow"
                autoComplete="off"
              />
            </label>
            <button type="submit" className="btn btn-primary btn-sm">
              {t.pt("search", "Search")}
            </button>
          </form>

          <div className="flex flex-col gap-3 sm:flex-row sm:flex-wrap sm:items-center sm:justify-between">
            <div id="discover-view-controls" className="flex flex-wrap items-center gap-3">
              <SegmentedControl
                id="discover-media-type"
                value={shownType}
                onChange={switchType}
                label={t("Media type")}
                segments={[
                  { value: "movie", id: "discover-type-movie", label: t("Movies"), icon: "film" },
                  {
                    value: "tv_show",
                    id: "discover-type-tv_show",
                    label: t("TV Shows"),
                    icon: "tv",
                  },
                  {
                    value: "person",
                    id: "discover-type-person",
                    label: t("People"),
                    icon: "user-group",
                  },
                ]}
              />
              {!people && (
                <SegmentedControl
                  id="discover-density-toggle"
                  value={density}
                  onChange={setDensity}
                  label={t("Grid density")}
                  iconOnly
                  segments={[
                    { value: "comfortable", label: t("Comfortable"), icon: "stop" },
                    { value: "compact", label: t("Compact"), icon: "view-columns" },
                    {
                      value: "dense",
                      label: t("Dense"),
                      icon: "table-cells",
                      className: "max-sm:hidden",
                    },
                  ]}
                />
              )}
              {!people && (
                <label className="flex cursor-pointer items-center gap-2">
                  <input
                    id="discover-hide-owned"
                    type="checkbox"
                    checked={hideOwned}
                    onChange={(e) => {
                      const next = e.target.checked;
                      setHideOwned(next);
                      savePrefs.mutate({ discover_hide_owned: next });
                    }}
                    className="toggle toggle-primary toggle-sm"
                  />
                  <span className={`text-sm ${hideOwned ? "" : "text-base-content/50"}`}>
                    {t("Hide in library")}
                  </span>
                </label>
              )}
              {!people && (ignoredCount > 0 || showIgnored) && (
                <label className="flex cursor-pointer items-center gap-2">
                  <input
                    id="discover-show-ignored"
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
            </div>

            {search.q ? (
              <div className="flex flex-wrap items-center gap-2">
                <div id="discover-search-chip" className="badge badge-lg gap-2">
                  {t('Results for "%{query}"', { query: search.q })}
                  <button
                    id="discover-search-clear"
                    type="button"
                    className="btn btn-circle btn-ghost btn-xs"
                    aria-label={t("Clear search")}
                    onClick={() => go(baseSearch(shownType))}
                  >
                    <HeroIcon name="x-mark" className="h-3.5 w-3.5" />
                  </button>
                </div>
              </div>
            ) : people ? null : (
              <div className="flex flex-wrap items-center gap-2">
                <div role="tablist" className="tabs tabs-box w-fit">
                  {categories.map((c) => (
                    <button
                      key={c}
                      type="button"
                      role="tab"
                      aria-selected={category === c}
                      className={`tab tab-sm ${category === c ? "tab-active" : ""}`}
                      onClick={() => switchCategory(c)}
                    >
                      {categoryLabel(t, c)}
                    </button>
                  ))}
                  {homeCountry && (
                    <button
                      id="discover-home-tab"
                      type="button"
                      role="tab"
                      aria-selected={category === "home"}
                      className={`tab tab-sm gap-1 ${category === "home" ? "tab-active" : ""}`}
                      onClick={() => switchCategory("home")}
                    >
                      <span aria-hidden="true">{countryFlag(homeCountry)}</span>
                      {countryName(homeCountry)}
                    </button>
                  )}
                  <button
                    type="button"
                    role="tab"
                    aria-selected={category === "discover"}
                    className={`tab tab-sm gap-1 ${category === "discover" ? "tab-active" : ""}`}
                    onClick={() => switchCategory("discover")}
                  >
                    <HeroIcon name="adjustments-horizontal" className="h-3.5 w-3.5" /> {t("Custom")}
                  </button>
                </div>

                <button
                  id="discover-country-settings-button"
                  type="button"
                  onClick={() => setSettingsOpen(true)}
                  className="btn btn-ghost btn-sm gap-1 text-base-content/70 transition-colors hover:text-base-content"
                >
                  <HeroIcon name={homeCountry ? "map-pin" : "plus"} className="h-4 w-4" />{" "}
                  {t("Your country")}
                </button>
              </div>
            )}
          </div>

          {category === "home" && source && (
            <div className="flex items-center gap-2">
              <Link
                id="discover-see-all-back"
                to="/discover"
                search={{ ...baseSearch(type), category: "home" } as never}
                className="btn btn-ghost btn-sm"
              >
                <HeroIcon name="arrow-left" className="h-4 w-4" /> {t("Back")}
              </Link>
              <h2 id="discover-see-all-title" className="text-lg font-semibold">
                {sourceLabel(t, source)}
              </h2>
            </div>
          )}

          {showFilters && (
            <form
              id="discover-filter-form"
              className="flex flex-wrap items-center gap-2"
              onSubmit={(e) => e.preventDefault()}
            >
              <div className="join">
                <select
                  name="genre"
                  className="join-item select select-bordered select-sm"
                  value={search.genre?.toString() ?? ""}
                  onChange={(e) =>
                    setFilter({ genre: e.target.value ? Number(e.target.value) : undefined })
                  }
                >
                  <option value="">{t("All Genres")}</option>
                  {(genres.data ?? []).map((g) => (
                    <option key={g.id} value={String(g.id)}>
                      {g.name}
                    </option>
                  ))}
                </select>
                <select
                  name="language"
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
                  id="discover-year-from"
                  name="year_from"
                  aria-label={t("From year")}
                  className="join-item select select-bordered select-sm"
                  value={search.year_from ?? ""}
                  onChange={(e) =>
                    setFilter({ year_from: e.target.value ? Number(e.target.value) : undefined })
                  }
                >
                  <option value="">{t("From: any")}</option>
                  {years.map((y) => (
                    <option key={y} value={y}>
                      {t("From %{year}", { year: y })}
                    </option>
                  ))}
                </select>
                <select
                  id="discover-year-to"
                  name="year_to"
                  aria-label={t("To year")}
                  className="join-item select select-bordered select-sm"
                  value={search.year_to ?? ""}
                  onChange={(e) =>
                    setFilter({ year_to: e.target.value ? Number(e.target.value) : undefined })
                  }
                >
                  <option value="">{t("To: any")}</option>
                  {years.map((y) => (
                    <option key={y} value={y}>
                      {t("To %{year}", { year: y })}
                    </option>
                  ))}
                </select>
                <select
                  name="rating"
                  className="join-item select select-bordered select-sm"
                  value={search.rating !== undefined ? String(Math.round(search.rating)) : ""}
                  onChange={(e) =>
                    setFilter({ rating: e.target.value ? Number(e.target.value) : undefined })
                  }
                >
                  <option value="">{t("Any Rating")}</option>
                  {RATINGS.map((r) => (
                    <option key={r} value={r}>
                      {t("%{rating}+ Stars", { rating: r })}
                    </option>
                  ))}
                </select>
              </div>

              <div className="divider divider-horizontal mx-0 hidden sm:flex" />
              <div className="flex items-center gap-1.5">
                <HeroIcon name="arrows-up-down" className="h-4 w-4 shrink-0 text-base-content/50" />
                <select
                  name="sort"
                  className="select select-bordered select-sm"
                  value={search.sort ?? sourceSort}
                  onChange={(e) =>
                    setFilter({ sort: e.target.value === sourceSort ? undefined : e.target.value })
                  }
                >
                  {sortValues(type).map((v) => (
                    <option key={v} value={v}>
                      {sortLabel(t, v)}
                    </option>
                  ))}
                </select>
              </div>
            </form>
          )}
        </div>
      </div>

      {people ? (
        <>
          <PeopleResults
            people={peopleList}
            loading={peopleResults.isPending}
            error={peopleResults.isError && peopleList.length === 0}
            onRetry={() => void peopleResults.refetch()}
          />
          {peopleList.length > 0 && (
            <LoadMoreSentinel
              id="discover-people-load-more"
              hasMore={!!peopleResults.hasNextPage}
              loadingMore={peopleResults.isFetchingNextPage}
              error={peopleResults.isError}
              onMore={() => void peopleResults.fetchNextPage()}
            />
          )}
        </>
      ) : landing ? (
        <RegionalRows
          sources={sources}
          type={type}
          hasServices={services.length > 0}
          rows={rows}
          retry={(param) => void rowQueries[sources.findIndex((s) => s.param === param)]?.refetch()}
          onOpenSettings={() => setSettingsOpen(true)}
          isIgnored={isIgnored}
          onIgnore={ignoreItem}
          onUnignore={unignoreItem}
          actions={actions}
          onSelectReport={setSelected}
          hidden={hidden}
        />
      ) : results.isPending ? (
        <GridSkeleton id="discover-grid-skeleton" columns={columns} />
      ) : results.isError && items.length === 0 ? (
        <div className="flex flex-col items-center justify-center gap-4 py-16">
          <div className="rounded-full bg-error/10 p-6">
            <HeroIcon name="exclamation-triangle" className="h-10 w-10 text-error" />
          </div>
          <div className="text-center">
            <p className="text-lg font-medium text-base-content/80">
              {t("Unable to load results")}
            </p>
            <p className="mt-1 text-sm text-base-content/50">
              {t("The metadata service is temporarily unavailable. Try a curated list instead.")}
            </p>
          </div>
        </div>
      ) : visible.length === 0 && restricted && !results.hasNextPage ? (
        <div
          id="discover-restricted-empty"
          className="flex flex-col items-center justify-center gap-4 py-16"
        >
          <div className="rounded-full bg-base-200 p-6">
            <HeroIcon name="lock-closed" className="h-10 w-10 text-base-content/40" />
          </div>
          <p className="text-lg font-medium text-base-content/80">
            {t("Nothing here is available for your account.")}
          </p>
        </div>
      ) : visible.length === 0 ? (
        <div className="flex flex-col items-center justify-center gap-4 py-16">
          <div className="rounded-full bg-base-200 p-6">
            <HeroIcon name="magnifying-glass" className="h-10 w-10 text-base-content/40" />
          </div>
          <div className="text-center">
            <p className="text-lg font-medium text-base-content/80">{t("No results found")}</p>
            <p className="mt-1 text-sm text-base-content/50">
              {t("Try adjusting your filters or search terms")}
            </p>
            {hideOwned && (
              <p className="mt-1 text-sm text-base-content/50">
                {t("Titles already in your library are hidden.")}
              </p>
            )}
          </div>
        </div>
      ) : (
        <>
          <div id="discover-grid" className={`grid gap-4 md:gap-5 ${columns}`}>
            {visible.map((item, index) => (
              <TitleCard
                key={refOf(item)}
                item={item}
                eager={index < 6}
                actions={actions}
                ignored={isIgnored(item)}
                onIgnore={() => ignoreItem(item)}
                onUnignore={() => unignoreItem(item)}
                onSelect={setSelected}
              />
            ))}
          </div>
          <LoadMoreSentinel
            id="discover-load-more"
            hasMore={!!results.hasNextPage}
            loadingMore={results.isFetchingNextPage}
            error={results.isError}
            onMore={loadMore}
          />
        </>
      )}

      {settingsOpen && (
        <CountrySettings
          savedCountry={homeCountry}
          savedServices={services}
          saving={savePrefs.isPending}
          onSave={(country, picked) => void saveCountry(country, picked)}
          onRemove={() => void saveCountry(null, [])}
          onClose={() => setSettingsOpen(false)}
        />
      )}

      {selectedItem && (
        <DiscoverDetailModal
          item={selectedItem}
          metadata={detailQuery.data ?? undefined}
          loading={detailQuery.isPending}
          error={detailQuery.isError}
          actions={actions}
          ignored={isIgnored(selectedItem)}
          onUnignore={() => unignoreItem(selectedItem)}
          onIgnore={() => ignoreItem(selectedItem)}
          onClose={() => {
            setSelected(null);
            setAddConfigFor(null);
          }}
        />
      )}

      {addConfigFor && (
        <AddConfigModal
          item={addConfigFor.item}
          mediaType={addConfigFor.mediaType}
          onClose={() => setAddConfigFor(null)}
          onSubmit={(config) => {
            const target = addConfigFor;
            setAddConfigFor(null);
            addMutation.mutate({ item: target.item, config });
          }}
        />
      )}

      {toast && (
        <div
          id="discover-ignore-toast"
          className="toast toast-bottom toast-center z-[60] max-lg:bottom-[calc(5.5rem+env(safe-area-inset-bottom,0px))]"
        >
          <div role="status" className="alert shadow-lg">
            <HeroIcon name="eye-slash" className="h-5 w-5" />
            <span>
              {toast.title ? t("Ignored %{title}", { title: toast.title }) : t("Title ignored")}
            </span>
            <button
              id="discover-ignore-toast-undo"
              type="button"
              className="btn btn-ghost btn-sm"
              onClick={() => unignore.mutate(toast.key)}
            >
              {t("Undo")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
