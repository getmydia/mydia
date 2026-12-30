import {
  type QueryClient,
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useNavigate, useSearch } from "@tanstack/react-router";
import { type ReactNode, useEffect, useId, useMemo, useRef, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { canEditMedia, meQuery, type User, useMe } from "../../app/auth";
import { registerEventInvalidations, useEventPayload } from "../../app/events";
import { GridDensityToggle, useGridDensity } from "../../app/GridDensityToggle";
import { gridColumnsClass } from "../../app/gridDensity";
import { showFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { AddToCollectionDialog } from "../collections/AddToCollectionDialog";
import { HeroIcon } from "../collections/heroIcons";
import { batchAutoSearchFlash, batchRefreshFlash } from "./autoSearch";
import {
  BatchDeleteModal,
  type DiskRemoval,
  itemsDeletedFlash,
  mergeRemovals,
  NO_REMOVAL,
} from "./deleteUi";
import { MoveDialog } from "./detail/MoveDialog";
import { HeroIcon as MaskIcon } from "./HeroIcon";
import { Icon } from "./icons";
import { ListHeader, ListRow } from "./ListRow";
import {
  DEFAULT_PARAMS,
  FIRST_PAGE,
  filtered,
  LETTERS,
  type ListingKind,
  type ListingParams,
  MAX_SHOWN,
  PROGRESS,
  parseParams,
  savedEntry,
  sortOptions,
  toRemembered,
  toSearch,
  windowStart,
  withSavedEntry,
} from "./listingParams";
import { type ApiPage, BASE_PATH, type Filters, fetchSlice } from "./listingQuery";
import { OtherMatches, useOtherMatches, withoutShown } from "./OtherMatches";
import {
  DEFAULT_POSTER_FIELDS,
  DetailLink,
  formatFileSize,
  POSTER_FIELDS,
  PosterCard,
  type PosterField,
  posterFieldLabel,
  type Row,
  resolvePosterFields,
} from "./PosterCard";
import { PRESETS, type Preset, presetLabel } from "./SeasonList";
import { SelectionToolbar } from "./selection";
import { usePageTitle } from "./usePageTitle";
import { useSelection } from "./useSelection";

type LibraryOption = components["schemas"]["LibraryPathOption"];
type Prefs = Record<string, unknown>;

/** Every library query; a library change makes all of them stale. */
export const libraryKey = ["library"] as const;
registerEventInvalidations("library.item_updated", [[...libraryKey]]);
// What a restricted user may see changed, and library path labels changed.
registerEventInvalidations("accounts.restrictions_changed", [[...libraryKey]]);
registerEventInvalidations("settings.library_paths_changed", [[...libraryKey, "library-options"]]);

/** `LibraryPath.movie_library_types/0` and `series_library_types/0`. */
const LIBRARY_TYPES: Record<ListingKind, string[]> = {
  movies: ["movies", "mixed"],
  tv: ["series", "mixed"],
};
/** `Window.@previous_batch`: a multiple of 12, so prepended rows fill whole grid rows. */
const PREVIOUS_BATCH = 48;
/** `MediaLive.Index.@auto_search_confirm_threshold`. */
const AUTO_SEARCH_CONFIRM_THRESHOLD = 50;
/** Deletes sent at once: each may remove a folder from disk. */
const DELETE_CONCURRENCY = 4;

/** A fetched slice of the listing, with where it starts. `initial` marks the page the letter put first. */
type Page = ApiPage & { offset: number; initial: boolean };
type PageParam = { offset: number | null; limit: number };

/**
 * A section page (`/sections/:id`, the section mode of `MediaLive.Index`):
 * the same listing over the section's rules, with its own heading, header
 * content and actions. `disabled` (unreadable rules) shows nothing.
 */
export type ListingSection = {
  id: string;
  name: string;
  icon?: string | null;
  disabled: boolean;
  header?: ReactNode;
  actions?: ReactNode;
};

/**
 * A page of the listing. The first one starts at the URL's letter: the whole
 * listing's `letter_offsets` come with the top slice, and when the letter
 * starts further down the window is fetched from there.
 */
async function fetchPage(
  kind: ListingKind,
  f: Filters,
  param: PageParam,
  sectionId?: string,
): Promise<Page> {
  if (param.offset !== null) {
    return {
      ...(await fetchSlice(kind, f, param.offset, param.limit, sectionId)),
      offset: param.offset,
      initial: false,
    };
  }
  const top = await fetchSlice(kind, f, 0, param.limit, sectionId);
  const start = windowStart(top.letter_offsets, f.letter, f.sort);
  if (start === 0) {
    return { ...top, offset: 0, initial: true };
  }
  return {
    ...(await fetchSlice(kind, f, start, param.limit, sectionId)),
    offset: start,
    initial: true,
  };
}

const optionsQuery = {
  queryKey: [...libraryKey, "library-options"],
  queryFn: async (): Promise<LibraryOption[]> => {
    const { data, error } = await api.GET("/api/v1/settings/library-paths/options");
    if (error || !data) {
      throw new Error("could not load libraries", { cause: error });
    }
    return data;
  },
  staleTime: 60_000,
};

/** Optimistically stores a preferences delta on `me`, then saves it; the server's merged map wins. */
function usePreferenceSaver(onError: () => void) {
  const queryClient = useQueryClient();
  const mutation = useMutation({
    mutationFn: async (delta: Prefs) => {
      const { data, error } = await api.PATCH("/api/v1/accounts/me/preferences", { body: delta });
      if (error || !data) {
        throw new Error("could not save preferences", { cause: error });
      }
      return data as Prefs;
    },
    onSuccess: (merged) => setPrefs(queryClient, () => merged),
    onError,
  });
  return (delta: Prefs) => {
    setPrefs(queryClient, (prefs) => ({ ...prefs, ...delta }));
    mutation.mutate(delta);
  };
}

function setPrefs(queryClient: QueryClient, update: (prefs: Prefs) => Prefs) {
  queryClient.setQueryData<User | null>(meQuery.queryKey, (u) =>
    u ? { ...u, preferences: update(u.preferences) } : u,
  );
}

/** `/movies`, `/tv` and `/sections/:id` (Elixir `MediaLive.Index`). */
export function ListingPage({ kind, section }: { kind: ListingKind; section?: ListingSection }) {
  const t = useT();
  const me = useMe();
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const raw = useSearch({ strict: false }) as Record<string, unknown>;
  const params = useMemo(() => parseParams(raw, kind), [raw, kind]);
  const prefs: Prefs = me.data?.preferences ?? {};
  const canEdit = canEditMedia(me.data?.role);
  const fields = resolvePosterFields(prefs.poster_fields);
  // A flash carried over a navigation (removing a section lands here).
  const [view, setView] = useState<"grid" | "list">("grid");
  const [density, setDensity] = useGridDensity();
  const [scanning, setScanning] = useState(false);
  const [pickerVersion, setPickerVersion] = useState(0);
  const [addingToCollection, setAddingToCollection] = useState(false);
  const [moveOpen, setMoveOpen] = useState(false);
  const [batchEditOpen, setBatchEditOpen] = useState(false);
  const [batchDeleteOpen, setBatchDeleteOpen] = useState(false);
  const [batchDeleteFiles, setBatchDeleteFiles] = useState(true);
  const [autoSearchConfirmOpen, setAutoSearchConfirmOpen] = useState(false);
  const sectionId = section?.id;
  const basePath = sectionId ? `/sections/${sectionId}` : BASE_PATH[kind];
  const heading = section ? section.name : kind === "movies" ? t("Movies") : t("TV Shows");

  useEffect(() => {
    document.title = `${heading} · Mydia`;
  }, [heading]);

  // Libraries: the filter is offered only when two or more fit this page, and
  // a URL library that is not one of them is ignored.
  const options = useQuery({ ...optionsQuery, enabled: !section });
  const qualityProfiles = useQuery({
    queryKey: ["quality", "profiles"],
    queryFn: async () => {
      const { data } = await api.GET("/api/v1/quality/profiles");
      return Array.isArray(data) ? data : [];
    },
    enabled: batchEditOpen,
  });
  const libraries = section
    ? []
    : (options.data ?? []).filter((o) => LIBRARY_TYPES[kind].includes(o.type));
  const offerLibraries = libraries.length >= 2;
  const filters: Filters = useMemo(() => {
    const library =
      offerLibraries && libraries.some((o) => o.id === params.library) ? params.library : null;
    const { shown: _shown, ...rest } = params;
    return { ...rest, library };
  }, [params, offerLibraries, libraries]);

  const items = useInfiniteQuery({
    queryKey: sectionId
      ? [...libraryKey, "section-items", sectionId, filters]
      : [...libraryKey, "items", kind, filters],
    // Only a fresh listing reads `shown`; pages already fetched keep their own params.
    initialPageParam: { offset: null, limit: params.shown } as PageParam,
    queryFn: ({ pageParam }) => fetchPage(kind, filters, pageParam, sectionId),
    getNextPageParam: (last) => {
      const end = last.offset + last.rows.length;
      return last.rows.length > 0 && end < last.total
        ? { offset: end, limit: FIRST_PAGE }
        : undefined;
    },
    getPreviousPageParam: (first) => {
      if (first.offset <= 0) {
        return undefined;
      }
      const from = Math.max(first.offset - PREVIOUS_BATCH, 0);
      return { offset: from, limit: first.offset - from };
    },
    enabled: (!params.library || options.isFetched || !!section) && !section?.disabled,
    placeholderData: (previous) => previous,
  });

  const pages = items.data?.pages ?? [];
  const summary = pages.find((p) => p.initial) ?? pages[0];
  const rows = useMemo(() => {
    const seen = new Set<string>();
    const out: { row: Row; index: number }[] = [];
    for (const page of items.data?.pages ?? []) {
      page.rows.forEach((row, i) => {
        if (seen.has(row.id)) {
          return;
        }
        seen.add(row.id);
        out.push({ row, index: page.offset + i });
      });
    }
    return out;
  }, [items.data]);

  const rowIds = useMemo(() => rows.map(({ row }) => row.id), [rows]);
  const {
    selecting,
    setSelecting,
    selected,
    select,
    toggle: toggleSelect,
    startWith: startSelection,
    clear: clearSelection,
    end: endSelection,
    track: trackSelection,
    deselect,
  } = useSelection(rowIds);
  // Ending the selection closes the move dialog, so the next one does not reopen it.
  useEffect(() => {
    if (!selecting) {
      setMoveOpen(false);
    }
  }, [selecting]);

  // `shown` follows the rows loaded from the letter down, so Back and reloads
  // rebuild the same window.
  const initial = pages.find((p) => p.initial);
  const last = pages[pages.length - 1];
  const loadedFromLetter = initial && last ? last.offset + last.rows.length - initial.offset : 0;
  // biome-ignore lint/correctness/useExhaustiveDependencies: only a change in the rows loaded patches `shown`; `go` reads this render's params
  useEffect(() => {
    if (!initial || items.isPlaceholderData) {
      return;
    }
    const shown = Math.min(Math.max(loadedFromLetter, FIRST_PAGE), MAX_SHOWN);
    if (shown !== params.shown) {
      go({ ...params, shown }, false, { resetScroll: false });
    }
    // Only a change in the rows loaded patches `shown`; `go` reads this render's params.
  }, [loadedFromLetter]);

  const saveListing = usePreferenceSaver(() => undefined);
  const savePosterFields = usePreferenceSaver(() =>
    showFlash({ kind: "error", text: t("Could not save poster display settings") }),
  );

  /**
   * Patches the URL (replacing history, like Elixir's `push_patch(replace: true)`).
   * The router scrolls to the top after every navigation unless `resetScroll` is
   * false, which a patch that keeps the reader's place must pass.
   */
  function go(
    next: ListingParams,
    remember: boolean,
    { forget = false, resetScroll = true }: { forget?: boolean; resetScroll?: boolean } = {},
  ) {
    void navigate({
      to: basePath as never,
      search: toSearch(next) as never,
      replace: true,
      // The entry stays the one it was: a "See all" link's keeps skipping the saved filters.
      state: true,
      resetScroll,
    });
    // Sections keep no remembered listing.
    if (!remember || section) {
      return;
    }
    // `RememberedListing.remember/3`: write only when the sort or filters on
    // screen change; Clear filters always writes.
    const pairs = toRemembered(next);
    const saved = savedEntry(prefs.library_listing, kind);
    const same = (a: Record<string, string>, b: Record<string, string>) =>
      JSON.stringify(sortKeys(a)) === JSON.stringify(sortKeys(b));
    if (!forget && (same(pairs, saved) || same(pairs, toRemembered(params)))) {
      return;
    }
    saveListing({ library_listing: withSavedEntry(prefs.library_listing, kind, pairs) });
  }
  /** A new listing starts at the top: no letter, the first page. */
  const change = (patch: Partial<ListingParams>) =>
    go({ ...params, ...patch, letter: null, shown: FIRST_PAGE }, true);

  // Search: debounced into the URL; a URL change from elsewhere (Back) wins.
  const [q, setQ] = useState(params.q);
  const pushed = useRef(params.q);
  useEffect(() => {
    if (params.q !== pushed.current) {
      pushed.current = params.q;
      setQ(params.q);
    }
  }, [params.q]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: push the debounced query only when it changes
  useEffect(() => {
    if (q === pushed.current) {
      return;
    }
    const timer = setTimeout(() => {
      pushed.current = q;
      change({ q });
    }, 300);
    return () => clearTimeout(timer);
  }, [q]);

  // Infinite scroll, and after an A-Z jump the rows above it on the way up.
  const listRef = useRef<HTMLDivElement>(null);
  const bottomRef = useRef<HTMLDivElement>(null);
  const topRef = useRef<HTMLDivElement>(null);
  const userScrolled = useRef(false);
  useEffect(() => {
    const mark = () => (userScrolled.current = true);
    const events = ["wheel", "touchmove", "keydown"] as const;
    for (const e of events) {
      window.addEventListener(e, mark, { passive: true });
    }
    return () => {
      for (const e of events) {
        window.removeEventListener(e, mark);
      }
    };
  }, []);
  // biome-ignore lint/correctness/useExhaustiveDependencies: re-observe the sentinels whenever the rendered row count changes
  useEffect(() => {
    if (typeof IntersectionObserver === "undefined") {
      return;
    }
    const observers: IntersectionObserver[] = [];
    if (bottomRef.current) {
      const o = new IntersectionObserver(
        (entries) => {
          if (
            entries.some((e) => e.isIntersecting) &&
            items.hasNextPage &&
            !items.isFetchingNextPage
          ) {
            void items.fetchNextPage();
          }
        },
        { rootMargin: "0px 0px 150% 0px" },
      );
      o.observe(bottomRef.current);
      observers.push(o);
    }
    if (topRef.current) {
      // No prefetch margin: a jump lands just below this, and loading above
      // before the user scrolls up would move the list under them.
      const o = new IntersectionObserver((entries) => {
        if (
          entries.some((e) => e.isIntersecting) &&
          userScrolled.current &&
          items.hasPreviousPage &&
          !items.isFetchingPreviousPage
        ) {
          void items.fetchPreviousPage();
        }
      });
      o.observe(topRef.current);
      observers.push(o);
    }
    return () => {
      for (const o of observers) {
        o.disconnect();
      }
    };
  }, [items, rows.length]);

  // A jump scrolls the list to the letter's first row once it has loaded.
  const pendingScroll = useRef(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: a letter jump scrolls once its page has loaded
  useEffect(() => {
    if (!pendingScroll.current || items.isPlaceholderData || !items.isSuccess) {
      return;
    }
    pendingScroll.current = false;
    userScrolled.current = false;
    listRef.current?.scrollIntoView?.({ block: "start" });
  }, [items.isPlaceholderData, items.isSuccess, params.letter]);
  const jump = (letter: string) => {
    pendingScroll.current = true;
    if (letter === params.letter) {
      pendingScroll.current = false;
      listRef.current?.scrollIntoView?.({ block: "start" });
      return;
    }
    // The effect above does the scrolling; for a letter already cached it runs
    // before the router's own reset, which would undo it.
    go({ ...params, letter, shown: FIRST_PAGE }, false, { resetScroll: false });
  };

  // Monitoring.
  const refresh = () => queryClient.invalidateQueries({ queryKey: libraryKey });
  const toggleMonitored = useMutation({
    mutationFn: async (row: Row) => {
      const monitored = !row.monitored;
      const { error, response } = await api.PATCH("/api/v1/library/items/{id}", {
        params: { path: { id: row.id } },
        body: { monitored },
      });
      if (error || !response.ok) {
        throw new Error("could not update", { cause: error });
      }
      return monitored;
    },
    onSuccess: (monitored) => {
      showFlash({
        kind: "info",
        text: monitored ? t("Monitoring enabled") : t("Monitoring disabled"),
      });
      void refresh();
    },
    onError: () => showFlash({ kind: "error", text: t("Failed to update monitoring status") }),
  });
  const batchMonitored = useMutation({
    mutationFn: async (monitored: boolean) => {
      const { data, error } = await api.POST("/api/v1/library/items/batch/monitored", {
        body: { ids: [...selected], monitored },
      });
      if (error || !data) {
        throw new Error("could not update", { cause: error });
      }
      return { count: data.updated, monitored };
    },
    onMutate: trackSelection,
    onSuccess: ({ count, monitored }, _, isCurrent) => {
      showFlash({
        kind: "info",
        text: monitored
          ? t.nt("%{count} item set to monitored", "%{count} items set to monitored", count)
          : t.nt("%{count} item set to unmonitored", "%{count} items set to unmonitored", count),
      });
      if (isCurrent()) {
        endSelection();
      }
      void refresh();
    },
    onError: () => showFlash({ kind: "error", text: t("Failed to update items") }),
  });
  const batchEdit = useMutation({
    mutationFn: async (change: {
      monitored: boolean | null;
      quality_profile_id: string | null;
      episode_monitoring: Preset | null;
    }) => {
      const body: components["schemas"]["LibraryBatchEditBody"] = {
        ids: [...selected],
      };
      if (change.monitored !== null) {
        body.monitored = change.monitored;
      }
      if (change.quality_profile_id) {
        body.quality_profile_id = change.quality_profile_id;
      }
      if (change.episode_monitoring) {
        body.episode_monitoring = change.episode_monitoring;
      }
      const { data, error } = await api.POST("/api/v1/library/items/batch/edit", { body });
      if (error || !data) {
        throw new Error("could not update", { cause: error });
      }
      return data.updated;
    },
    onMutate: trackSelection,
    onSuccess: (count, _, isCurrent) => {
      showFlash({
        kind: "info",
        text: t.nt(
          "%{count} item updated successfully",
          "%{count} items updated successfully",
          count,
        ),
      });
      setBatchEditOpen(false);
      if (isCurrent()) {
        endSelection();
      }
      void refresh();
    },
    onError: () => {
      showFlash({ kind: "error", text: t("Failed to update items") });
      setBatchEditOpen(false);
    },
  });
  const batchReclassify = useMutation({
    mutationFn: async () => {
      const { data, error } = await api.POST("/api/v1/library/items/batch/reclassify", {
        body: { ids: [...selected] },
      });
      if (error || !data) {
        throw new Error("could not reclassify", { cause: error });
      }
      return data;
    },
    onMutate: trackSelection,
    onSuccess: (summary, _, isCurrent) => {
      showFlash({ kind: "info", text: reclassifyFlash(t, summary) });
      if (isCurrent()) {
        endSelection();
      }
      void refresh();
    },
    onError: () => showFlash({ kind: "error", text: t("Failed to update items") }),
  });
  const batchRefresh = useMutation({
    mutationFn: async () => {
      const { data, error } = await api.POST("/api/v1/metadata/items/batch/refresh", {
        body: { ids: [...selected] },
      });
      if (error || !data) {
        throw new Error("could not queue refreshes", { cause: error });
      }
      return data;
    },
    onMutate: trackSelection,
    onSuccess: (result, _, isCurrent) => {
      showFlash({ kind: "info", text: batchRefreshFlash(t, result) });
      if (isCurrent()) {
        endSelection();
      }
    },
    onError: () => showFlash({ kind: "error", text: t("Failed to refresh metadata") }),
  });
  const batchAutoSearch = useMutation({
    mutationFn: async (ids: string[]) => {
      const { data, error, response } = await api.POST("/api/v1/library/items/batch/search", {
        body: { ids },
      });
      if (error || !data || !response.ok) {
        throw new Error("could not queue searches", { cause: error });
      }
      return data;
    },
    onMutate: trackSelection,
    onSuccess: (result, _, isCurrent) => {
      showFlash({ kind: "info", text: batchAutoSearchFlash(t, result) });
      setAutoSearchConfirmOpen(false);
      if (isCurrent()) {
        endSelection();
      }
      void refresh();
    },
    onError: () => {
      setAutoSearchConfirmOpen(false);
      showFlash({ kind: "error", text: t("Failed to queue searches") });
    },
  });
  const batchDelete = useMutation({
    mutationFn: async ({ ids, deleteFiles }: { ids: string[]; deleteFiles: boolean }) => {
      const removed: DiskRemoval[] = [];
      const failed: string[] = [];
      const waiting = [...ids];
      const work = async () => {
        for (let id = waiting.shift(); id !== undefined; id = waiting.shift()) {
          try {
            const { data, error, response } = await api.DELETE("/api/v1/library/items/{id}", {
              params: { path: { id }, query: { delete_files: deleteFiles } },
            });
            if (response.ok && !error) {
              removed.push(data ?? NO_REMOVAL);
            } else if (response.status !== 404) {
              // Something else already deleted an item that is not found.
              failed.push(id);
            }
          } catch {
            failed.push(id);
          }
        }
      };
      await Promise.all(Array.from({ length: DELETE_CONCURRENCY }, work));
      return { count: removed.length, failed, deleteFiles, removal: mergeRemovals(removed) };
    },
    onMutate: trackSelection,
    onSuccess: ({ count, failed, deleteFiles, removal }, { ids }, isCurrent) => {
      setBatchDeleteOpen(false);
      setBatchDeleteFiles(true);
      const current = isCurrent();
      if (current && failed.length > 0) {
        // What could not be deleted stays selected, to try again.
        select(failed);
      } else if (current) {
        endSelection();
      } else {
        deselect(ids.filter((id) => !failed.includes(id)));
      }
      const deleted = itemsDeletedFlash(t, count, deleteFiles, removal);
      if (failed.length === 0) {
        showFlash(deleted);
      } else {
        const left = current
          ? t.nt(
              "%{count} item could not be deleted and is still selected.",
              "%{count} items could not be deleted and are still selected.",
              failed.length,
            )
          : t.nt(
              "%{count} item could not be deleted.",
              "%{count} items could not be deleted.",
              failed.length,
            );
        showFlash({ kind: "error", text: count > 0 ? `${deleted.text} ${left}` : left });
      }
      void refresh();
    },
    onError: () => {
      setBatchDeleteOpen(false);
      showFlash({ kind: "error", text: t("Failed to delete items") });
    },
  });

  // Selection: "Select all" means every match, not only the rows loaded.
  const total = summary?.total ?? 0;
  // Every id of the filtered listing, read page by page.
  const selectAllIds = useMutation({
    mutationFn: async () => {
      const ids: string[] = [];
      for (let offset = 0; offset < total; offset += MAX_SHOWN) {
        const slice = await fetchSlice(kind, filters, offset, MAX_SHOWN, sectionId);
        ids.push(...slice.rows.map((r) => r.id));
        if (slice.rows.length === 0) {
          break;
        }
      }
      return ids;
    },
    onMutate: trackSelection,
    onSuccess: (ids, _, isCurrent) => {
      if (isCurrent()) {
        select(ids);
      }
    },
    onError: () => showFlash({ kind: "error", text: t("Something went wrong") }),
  });
  // A different listing drops the selection's meaning; a letter jump keeps it.
  const filtersKey = JSON.stringify({ ...filters, letter: null });
  // biome-ignore lint/correctness/useExhaustiveDependencies: a different listing (filters key) clears the selection
  useEffect(() => clearSelection(), [filtersKey]);

  usePageTitle(heading);
  const scanType = kind === "movies" ? "movies" : "series";
  const showScanControls = !section;
  const startScan = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/library/scan");
      if (response.status === 409) {
        return { job_id: 0, conflict: true };
      }
      if (!response.ok || error || !data) {
        throw new Error("scan failed", { cause: error });
      }
      return data;
    },
    onSuccess: (data) => {
      // The scan job is unique: a deduped insert names an already queued scan
      // (`MediaLive.Index.LibraryActions.start_scan/1`). Do not switch into a
      // scanning state no broadcast will clear.
      if (data.conflict) {
        showFlash({ kind: "info", text: t("A library scan is already queued") });
        return;
      }
      setScanning(true);
      showFlash({ kind: "info", text: t("Library scan started...") });
    },
    onError: () => showFlash({ kind: "error", text: t("Failed to start library scan") }),
  });
  const matchesScan = (payload: unknown) =>
    (payload as { type?: string } | undefined)?.type === scanType;
  useEventPayload("library.scan_started", (p) => matchesScan(p) && setScanning(true));
  useEventPayload("library.scan_failed", (p) => {
    setScanning(false);
    showFlash({
      kind: "error",
      text: t("Library scan failed: %{error}", { error: (p as { error?: string }).error ?? "" }),
    });
  });
  useEventPayload("library.scan_completed", (p) => {
    if (!matchesScan(p)) {
      return;
    }
    const c = p as {
      new_files: number;
      modified_files: number;
      deleted_files: number;
      auto_linked: number;
    };
    const parts = [
      ...(c.new_files > 0 ? [t("%{count} new", { count: c.new_files })] : []),
      ...(c.modified_files > 0 ? [t("%{count} modified", { count: c.modified_files })] : []),
      ...(c.deleted_files > 0 ? [t("%{count} removed", { count: c.deleted_files })] : []),
      ...(c.auto_linked > 0
        ? [t("%{count} imported automatically", { count: c.auto_linked })]
        : []),
    ];
    setScanning(false);
    showFlash({
      kind: "info",
      text:
        parts.length === 0
          ? t("Library scan completed: No changes detected")
          : t("Library scan completed: %{changes}", { changes: parts.join(", ") }),
    });
  });

  const loading = !items.data && !section?.disabled;
  const empty = (items.isSuccess && total === 0) || !!section?.disabled;
  const offsets = summary?.letter_offsets ?? {};
  const showLetters = Object.keys(offsets).length > 0;
  const matchStart = summary?.description_match_start ?? null;
  const href = (row: Row) => (section ? sectionHref(row) : `${BASE_PATH[kind]}/${row.id}`);
  // Matches filed on other pages go right after this page's title matches, once
  // those are all loaded, and before the ones found only in a description.
  const otherMatches = useOtherMatches(kind, filters, sectionId);
  const titlesLoaded =
    !!items.data &&
    (matchStart === null ? !items.hasNextPage : rows.some(({ index }) => index >= matchStart));
  const otherGroups =
    titlesLoaded && !selecting && !section?.disabled ? withoutShown(otherMatches, rowIds) : [];
  const titleRows = otherGroups.length > 0 ? rows.filter((r) => !inDescription(r)) : rows;
  const descriptionRows = otherGroups.length > 0 ? rows.filter(inDescription) : [];
  function inDescription({ index }: { index: number }) {
    return matchStart !== null && index >= matchStart;
  }
  const cardProps = (row: Row) => ({
    row,
    href: href(row),
    fields,
    canEdit,
    selecting,
    selected: selected.has(row.id),
    onStartSelect: () => startSelection(row.id),
    onToggleSelect: () => toggleSelect(row.id),
    onToggleMonitored: () => toggleMonitored.mutate(row),
  });

  // Another page's matches only link to their titles: "Select all", the counts
  // and the bulk actions are about this page's listing.
  const otherCardProps = (row: Row) => ({
    ...cardProps(row),
    href: sectionHref(row),
    canEdit: false,
  });

  /** Rows as the chosen view's grid or table, with the divider before the description matches. */
  const renderRows = (
    entries: { row: Row; index: number }[],
    label: string,
    props: typeof cardProps = cardProps,
  ) =>
    view === "grid" ? (
      <ul
        aria-label={label}
        className={`grid gap-3 md:gap-4 ${props === cardProps ? "pb-6 md:pb-8" : ""} ${gridColumnsClass(density)}`}
      >
        {entries.flatMap(({ row, index }) => [
          ...(index === matchStart ? [<DescriptionDivider key="description-divider" />] : []),
          <PosterCard key={row.id} {...props(row)} />,
        ])}
      </ul>
    ) : (
      <div
        className={`card overflow-hidden bg-base-100 shadow-lg ${otherGroups.length > 0 && props === cardProps ? "mb-6 md:mb-8" : ""}`}
      >
        <table className="table" aria-label={label}>
          <ListHeader />
          <tbody>
            {entries.flatMap(({ row, index }) => [
              ...(index !== matchStart
                ? []
                : [
                    <tr key="description-divider">
                      <td colSpan={7}>
                        <div className="divider my-2 px-4 text-sm text-base-content/60">
                          {t("Matched in description")}
                        </div>
                      </td>
                    </tr>,
                  ]),
              <ListRow key={row.id} {...props(row)} />,
            ])}
          </tbody>
        </table>
      </div>
    );

  return (
    <div className={`flex h-full flex-col ${showLetters ? "sm:max-lg:pr-5" : ""}`}>
      <div className="mb-4 flex flex-col gap-3 md:mb-6 md:flex-row md:items-center md:justify-between md:gap-4">
        <div>
          <div className="flex items-center gap-3">
            {section?.icon && <HeroIcon name={section.icon} className="h-7 w-7 text-primary" />}
            <h1 id={section ? "section-heading" : undefined} className="text-3xl font-bold">
              {heading}
            </h1>
          </div>
          {loading ? (
            <div className="skeleton mt-1 h-9 w-48" />
          ) : (
            <div className="stats stats-horizontal mt-1 rounded-none bg-transparent">
              <div className="stat px-0 py-0 pr-6">
                <div className="stat-title text-xs">{t("Items")}</div>
                <div id="library-item-count" className="stat-value text-2xl tabular-nums">
                  {total}
                </div>
              </div>
              <div className="stat px-6 py-0">
                <div className="stat-title text-xs">{t("On disk")}</div>
                <div id="library-total-size" className="stat-value text-2xl tabular-nums">
                  {formatFileSize(summary?.total_size ?? 0)}
                </div>
              </div>
            </div>
          )}
          {section?.header}
        </div>
        <div className="flex flex-wrap items-center gap-2">
          {canEdit && (
            <button
              type="button"
              className={`btn btn-sm gap-1 border-base-content/20 ${selecting ? "btn-active" : ""}`}
              title={selecting ? t("Exit selection mode") : t("Enter selection mode")}
              onClick={() => (selecting ? endSelection() : setSelecting(true))}
            >
              <Icon name="check-circle" className="h-4 w-4" />
              <span className="hidden sm:inline">
                {selecting ? t.pt("selection", "Selecting") : t.pt("selection", "Select")}
              </span>
            </button>
          )}
          {section?.actions}
          {showScanControls && (
            <button
              type="button"
              className={`btn btn-sm gap-2 border-base-content/20 ${scanning ? "btn-disabled loading" : ""}`}
              title={t("Scan library for new media")}
              disabled={scanning || startScan.isPending}
              onClick={() => startScan.mutate()}
            >
              {scanning ? (
                <>
                  <span className="loading loading-spinner loading-sm" />
                  <span className="hidden sm:inline">{t("Scanning...")}</span>
                </>
              ) : (
                <>
                  <MaskIcon name="hero-arrow-path" className="h-4 w-4" />
                  <span className="hidden sm:inline">{t("Re-scan")}</span>
                </>
              )}
            </button>
          )}
          {showScanControls && (
            <DetailLink
              href={`/discover?type=${kind === "movies" ? "movie" : "tv_show"}`}
              className="btn btn-primary btn-sm"
            >
              <MaskIcon
                name={me.data?.role === "guest" ? "hero-paper-airplane" : "hero-plus"}
                className="h-5 w-5"
              />
              <span className="ml-1 hidden sm:inline">
                {me.data?.role === "guest"
                  ? kind === "movies"
                    ? t("Request Movie")
                    : t("Request Series")
                  : kind === "movies"
                    ? t("Add Movie")
                    : t("Add Series")}
              </span>
            </DetailLink>
          )}
          {showScanControls && (
            <DetailLink
              href={`/import?type=${kind === "movies" ? "movies" : "tv"}`}
              className="btn btn-secondary btn-sm"
            >
              <MaskIcon name="hero-arrow-down-tray" className="h-5 w-5" />
              <span className="ml-1 hidden sm:inline">{t.pt("library", "Import Files")}</span>
            </DetailLink>
          )}
          <div className="ml-auto flex flex-nowrap items-center gap-2">
            <ViewToggle view={view} onChange={setView} />
            {view === "grid" && <GridDensityToggle density={density} onChange={setDensity} />}
            {view === "grid" && (
              <PosterFieldsMenu
                fields={fields}
                onChange={(next) => savePosterFields({ poster_fields: next })}
              />
            )}
          </div>
        </div>
      </div>

      <div className="mb-4 flex flex-col gap-3 md:mb-6 md:flex-row md:flex-wrap md:gap-4">
        <div className="flex-1 md:min-w-64">
          <input
            type="text"
            value={q}
            onChange={(e) => setQ(e.target.value)}
            placeholder={t("Search media...")}
            aria-label={t("Search media...")}
            className="input input-bordered w-full"
          />
        </div>
        {/* One item from `md` up, so the filters move to their own row before they squash the search. */}
        <div className="contents md:flex md:min-w-0 md:gap-4">
          <div className="join">
            {offerLibraries && (
              <select
                className="select select-bordered join-item"
                title={t("Library")}
                aria-label={t("Library")}
                value={filters.library ?? ""}
                onChange={(e) => change({ library: e.target.value || null })}
              >
                <option value="">{t("All libraries")}</option>
                {libraries.map((lp) => (
                  <option key={lp.id} value={lp.id}>
                    {lp.label}
                  </option>
                ))}
              </select>
            )}
            <select
              className="select select-bordered join-item"
              aria-label={t("All Progress")}
              value={params.progress ?? ""}
              onChange={(e) =>
                change({ progress: PROGRESS.find((p) => p === e.target.value) ?? null })
              }
            >
              <option value="">{t("All Progress")}</option>
              <option value="missing">{t.pt("library progress", "Missing")}</option>
              <option value="partial">{t.pt("library progress", "Partial")}</option>
              <option value="downloading">{t.pt("library progress", "Downloading")}</option>
              <option value="downloaded">{t.pt("library progress", "Downloaded")}</option>
              <option value="upcoming">{t.pt("library progress", "Upcoming")}</option>
            </select>
            <select
              className="select select-bordered join-item"
              aria-label={t("All Status")}
              value={params.monitored === null ? "all" : String(params.monitored)}
              onChange={(e) =>
                change({
                  monitored:
                    e.target.value === "true" ? true : e.target.value === "false" ? false : null,
                })
              }
            >
              <option value="all">{t("All Status")}</option>
              <option value="true">{t.pt("monitoring", "Monitored")}</option>
              <option value="false">{t.pt("monitoring", "Unmonitored")}</option>
            </select>
            <select
              className="select select-bordered join-item"
              aria-label={t("All Quality")}
              value={params.quality ?? ""}
              onChange={(e) =>
                change({ quality: parseParams({ quality: e.target.value }, kind).quality })
              }
            >
              <option value="">{t("All Quality")}</option>
              <option value="720p">720p</option>
              <option value="1080p">1080p</option>
              <option value="2160p">4K</option>
            </select>
            <select
              className="select select-bordered join-item"
              title={t("Sort by")}
              aria-label={t("Sort by")}
              value={params.sort}
              onChange={(e) => change({ sort: parseParams({ sort: e.target.value }, kind).sort })}
            >
              {sortOptions(kind).map((group) => (
                <optgroup key={group.label} label={t(group.label)}>
                  {group.options.map((o) => (
                    <option key={o.value} value={o.value}>
                      {t(o.label)}
                    </option>
                  ))}
                </optgroup>
              ))}
            </select>
          </div>
          {showLetters && (
            <LetterPicker
              key={pickerVersion}
              offsets={offsets}
              onJump={(l) => {
                setPickerVersion((v) => v + 1);
                jump(l);
              }}
            />
          )}
          {filtered(params) && (
            <button
              type="button"
              className="btn btn-ghost btn-sm gap-1 self-center"
              onClick={() => {
                pushed.current = "";
                setQ("");
                go({ ...DEFAULT_PARAMS }, true, { forget: true });
              }}
            >
              <Icon name="x-mark" className="h-4 w-4" /> {t.pt("filters", "Clear filters")}
            </button>
          )}
        </div>
      </div>

      {loading && (
        <div className={`grid gap-3 md:gap-4 ${gridColumnsClass(density)}`} aria-hidden="true">
          {Array.from({ length: 12 }, (_, i) => (
            // biome-ignore lint/suspicious/noArrayIndexKey: static skeleton placeholders with no identity beyond position
            <div key={i} className="skeleton aspect-[2/3] w-full" />
          ))}
        </div>
      )}

      {empty && (
        <div
          className={`flex flex-col items-center justify-center ${otherGroups.length > 0 ? "py-8" : "py-16"}`}
        >
          <Icon name="film" className="mb-4 h-16 w-16 text-base-content/30" />
          <h3 className="mb-2 text-xl font-semibold text-base-content/70">{t("No media found")}</h3>
          <p className="text-base-content/50">
            {params.q !== ""
              ? otherGroups.length > 0
                ? t('No results for "%{query}" in %{page}.', { query: params.q, page: heading })
                : t('No results for "%{query}".', { query: params.q })
              : t("Add some media to get started")}
          </p>
        </div>
      )}

      {showLetters && <LetterBar offsets={offsets} onJump={jump} />}

      {items.hasPreviousPage && (
        <div ref={topRef} className="flex justify-center py-8">
          <span className="loading loading-spinner loading-md text-primary" />
        </div>
      )}

      <div
        ref={listRef}
        // Shift-click would otherwise also select the titles' text.
        className={`max-lg:scroll-mt-16 ${showLetters ? "lg:pr-8" : ""} ${selecting ? "select-none" : ""}`}
      >
        {!loading && titleRows.length > 0 && renderRows(titleRows, t("Media items"))}
        {otherGroups.length > 0 && (
          <OtherMatches groups={otherGroups}>
            {(found, label) =>
              renderRows(
                found.map((row) => ({ row, index: -1 })),
                label,
                otherCardProps,
              )
            }
          </OtherMatches>
        )}
        {descriptionRows.length > 0 && renderRows(descriptionRows, t("Matched in description"))}
      </div>

      <div ref={bottomRef} className="flex justify-center py-8">
        {items.hasNextPage && <span className="loading loading-spinner loading-md text-primary" />}
      </div>

      {selecting && (
        <SelectionToolbar
          count={selected.size}
          total={total}
          selectingAll={selectAllIds.isPending}
          onSelectAll={() => selectAllIds.mutate()}
          onClear={clearSelection}
          onDone={endSelection}
          autoSearch={{
            busy: batchAutoSearch.isPending,
            run: () =>
              selected.size > AUTO_SEARCH_CONFIRM_THRESHOLD
                ? setAutoSearchConfirmOpen(true)
                : batchAutoSearch.mutate([...selected]),
          }}
          monitor={{ busy: batchMonitored.isPending, run: () => batchMonitored.mutate(true) }}
          unmonitor={{ busy: batchMonitored.isPending, run: () => batchMonitored.mutate(false) }}
          edit={{ run: () => setBatchEditOpen(true) }}
          addToCollection={{ run: () => setAddingToCollection(true) }}
          refresh={{ busy: batchRefresh.isPending, run: () => batchRefresh.mutate() }}
          reclassify={{ busy: batchReclassify.isPending, run: () => batchReclassify.mutate() }}
          move={{ run: () => setMoveOpen(true) }}
          remove={{
            busy: batchDelete.isPending,
            run: () => {
              setBatchDeleteFiles(true);
              setBatchDeleteOpen(true);
            },
          }}
        />
      )}

      {/* Ending the selection closes the dialog: it never moves what it did not show. */}
      {moveOpen && selecting && (
        <MoveDialog
          ids={[...selected]}
          onClose={() => setMoveOpen(false)}
          onMoving={endSelection}
        />
      )}

      {addingToCollection && (
        <AddToCollectionDialog
          ids={[...selected]}
          onClose={() => setAddingToCollection(false)}
          onDone={(text) => {
            showFlash({ kind: "info", text });
            setAddingToCollection(false);
            endSelection();
          }}
          onError={(text) => {
            showFlash({ kind: "error", text });
            setAddingToCollection(false);
          }}
        />
      )}

      {autoSearchConfirmOpen && (
        <div
          id="auto-search-confirm-modal"
          className="modal modal-open"
          role="dialog"
          aria-modal="true"
          aria-labelledby="auto-search-confirm-title"
        >
          <div className="modal-box">
            <h3 id="auto-search-confirm-title" className="mb-4 text-lg font-bold">
              {t("Search for many items?")}
            </h3>
            <p>
              {t.nt(
                "This will queue searches for %{count} selected item. Searches run two at a time, so a batch this size can take hours of indexer requests to work through.",
                "This will queue searches for %{count} selected items. Searches run two at a time, so a batch this size can take hours of indexer requests to work through.",
                selected.size,
              )}
            </p>
            <div className="modal-action">
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => setAutoSearchConfirmOpen(false)}
              >
                {t("Cancel")}
              </button>
              <button
                id="confirm-batch-auto-search-btn"
                type="button"
                className="btn btn-primary"
                disabled={batchAutoSearch.isPending}
                onClick={() => batchAutoSearch.mutate([...selected])}
              >
                <Icon name="magnifying-glass" className="h-4 w-4" /> {t("Queue searches")}
              </button>
            </div>
          </div>
          {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
          {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
          <div className="modal-backdrop" onClick={() => setAutoSearchConfirmOpen(false)} />
        </div>
      )}

      {batchEditOpen && (
        <BatchEditModal
          count={selected.size}
          profiles={qualityProfiles.data ?? []}
          shows={kind !== "movies" || section !== undefined}
          busy={batchEdit.isPending}
          onClose={() => setBatchEditOpen(false)}
          onSubmit={(change) => batchEdit.mutate(change)}
        />
      )}

      {batchDeleteOpen && (
        <BatchDeleteModal
          count={selected.size}
          deleteFiles={batchDeleteFiles}
          busy={batchDelete.isPending}
          onToggle={setBatchDeleteFiles}
          onClose={() => {
            setBatchDeleteOpen(false);
            setBatchDeleteFiles(true);
          }}
          onConfirm={() =>
            batchDelete.mutate({ ids: [...selected], deleteFiles: batchDeleteFiles })
          }
        />
      )}
    </div>
  );
}

/** `MediaLive.Index.ReclassifyFlash.message/1`. */
function reclassifyFlash(
  t: ReturnType<typeof useT>,
  s: { updated: number; skipped: number; unchanged: number },
): string {
  if (s.updated > 0 && s.skipped > 0) {
    return t.nt(
      "Reclassified %{count} item, %{skipped} skipped (category override)",
      "Reclassified %{count} items, %{skipped} skipped (category override)",
      s.updated,
      { skipped: s.skipped },
    );
  }
  if (s.updated > 0) {
    return t.nt("Reclassified %{count} item", "Reclassified %{count} items", s.updated);
  }
  if (s.skipped > 0) {
    return t.nt(
      "No changes - %{count} item has category override",
      "No changes - %{count} items have category override",
      s.skipped,
    );
  }
  return t("No category changes detected");
}

/** `MediaLive.Index`'s batch edit modal: only changed fields are sent. */
function BatchEditModal({
  count,
  profiles,
  shows,
  busy,
  onClose,
  onSubmit,
}: {
  count: number;
  /** Whether the listing can hold shows, which alone have episodes. */
  shows: boolean;
  profiles: { id: string; name: string }[];
  busy: boolean;
  onClose: () => void;
  onSubmit: (change: {
    monitored: boolean | null;
    quality_profile_id: string | null;
    episode_monitoring: Preset | null;
  }) => void;
}) {
  const t = useT();
  const [profileId, setProfileId] = useState("");
  const [monitored, setMonitored] = useState("no_change");
  const [preset, setPreset] = useState<Preset | "">("");
  const title = useId();
  return (
    <div className="modal modal-open" role="dialog" aria-modal="true" aria-labelledby={title}>
      <div className="modal-box">
        <h3 id={title} className="mb-4 text-lg font-bold">
          {t("Batch Edit")}
        </h3>
        <div role="note" className="alert alert-info mb-4">
          <span>
            {t.nt(
              "Editing %{count} item. Only fields you change will be updated.",
              "Editing %{count} items. Only fields you change will be updated.",
              count,
            )}
          </span>
        </div>
        <form
          id="batch-edit-form"
          onSubmit={(e) => {
            e.preventDefault();
            onSubmit({
              quality_profile_id: profileId || null,
              monitored: monitored === "no_change" ? null : monitored === "true",
              episode_monitoring: preset || null,
            });
          }}
        >
          <label className="label" htmlFor="batch-edit-quality-profile">
            <span className="label-text">{t("Quality Profile")}</span>
          </label>
          <select
            id="batch-edit-quality-profile"
            className="select select-bordered mb-4 w-full"
            value={profileId}
            onChange={(e) => setProfileId(e.target.value)}
          >
            <option value="">{t("— No change —")}</option>
            {profiles.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name}
              </option>
            ))}
          </select>
          <label className="label" htmlFor="batch-edit-monitored">
            <span className="label-text">{t("Monitored Status")}</span>
          </label>
          <select
            id="batch-edit-monitored"
            className="select select-bordered w-full"
            value={monitored}
            onChange={(e) => setMonitored(e.target.value)}
          >
            <option value="no_change">{t("— No change —")}</option>
            <option value="true">{t.pt("monitoring", "Monitored")}</option>
            <option value="false">{t.pt("monitoring", "Unmonitored")}</option>
          </select>
          {shows && (
            <>
              <label className="label mt-4" htmlFor="batch-edit-episode-monitoring">
                <span className="label-text">{t("Episode Monitoring")}</span>
              </label>
              <select
                id="batch-edit-episode-monitoring"
                className="select select-bordered w-full"
                value={preset}
                onChange={(e) => setPreset(e.target.value as Preset | "")}
              >
                <option value="">{t("— No change —")}</option>
                {PRESETS.map((p) => (
                  <option key={p} value={p}>
                    {presetLabel(t, p)}
                  </option>
                ))}
              </select>
              <p className="mt-1 text-xs text-base-content/60">
                {t(
                  "Replaces which episodes of each selected show are monitored. Future Episodes includes episodes announced later.",
                )}
              </p>
            </>
          )}
        </form>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" form="batch-edit-form" className="btn btn-primary" disabled={busy}>
            <Icon name="check" className="h-4 w-4" /> {t("Apply Changes")}
          </button>
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}

/** A section mixes movies and shows: the category picks the detail path. */
function sectionHref(row: Row): string {
  const c = row.category ?? "";
  if (c.endsWith("_movie") || c === "movie") {
    return `/movies/${row.id}`;
  }
  if (c.endsWith("_series") || c === "tv_show") {
    return `/tv/${row.id}`;
  }
  return `/media/${row.id}`;
}

function sortKeys(o: Record<string, string>): [string, string][] {
  return Object.entries(o).sort(([a], [b]) => a.localeCompare(b));
}

function DescriptionDivider() {
  const t = useT();
  return (
    // biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity)
    // biome-ignore lint/a11y/noNoninteractiveElementToInteractiveRole: mirrors Elixir markup (UI parity)
    <li role="separator" className="divider col-span-full text-sm text-base-content/60">
      {t("Matched in description")}
    </li>
  );
}

/** The A-Z strip: letters with titles jump, the rest are dimmed and inert. */
/** `alpha_jump_picker/1`: phones get a select in the toolbar instead of the strip. */
function LetterPicker({
  offsets,
  onJump,
}: {
  offsets: Record<string, number>;
  onJump: (letter: string) => void;
}) {
  const t = useT();
  return (
    <form id="alpha-jump-picker" className="sm:hidden" onSubmit={(e) => e.preventDefault()}>
      <select
        name="letter"
        aria-label={t("Jump to letter")}
        className="select select-sm select-bordered w-full"
        defaultValue=""
        onChange={(e) => e.target.value && onJump(e.target.value)}
      >
        <option value="">{t("Jump to letter")}</option>
        {LETTERS.filter((l) => offsets[l] !== undefined).map((l) => (
          <option key={l} value={l}>
            {l.toUpperCase()}
          </option>
        ))}
      </select>
    </form>
  );
}

function LetterBar({
  offsets,
  onJump,
}: {
  offsets: Record<string, number>;
  onJump: (letter: string) => void;
}) {
  const t = useT();
  return (
    <nav
      aria-label={t("Jump to letter")}
      className="fixed top-24 right-0.5 bottom-[calc(6rem+env(safe-area-inset-bottom,0px))] z-30 hidden touch-none flex-col items-center justify-between rounded-full bg-base-100/70 px-0.5 py-1 backdrop-blur select-none sm:flex lg:top-1/2 lg:right-1 lg:bottom-auto lg:-translate-y-1/2 lg:justify-center lg:gap-0.5"
    >
      {LETTERS.map((letter) => {
        const label =
          letter === "#" ? t("Titles starting with a number or symbol") : letter.toUpperCase();
        return offsets[letter] !== undefined ? (
          <a
            key={letter}
            href={`?letter=${encodeURIComponent(letter)}`}
            aria-label={label}
            className="w-5 text-center text-[10px] leading-tight text-base-content/80 hover:text-primary lg:text-xs"
            onClick={(e) => {
              e.preventDefault();
              onJump(letter);
            }}
          >
            {letter.toUpperCase()}
          </a>
        ) : (
          <span
            key={letter}
            aria-disabled="true"
            className="w-5 text-center text-[10px] leading-tight text-base-content/30 lg:text-xs"
          >
            {letter.toUpperCase()}
          </span>
        );
      })}
    </nav>
  );
}

function ViewToggle({
  view,
  onChange,
}: {
  view: "grid" | "list";
  onChange: (v: "grid" | "list") => void;
}) {
  const t = useT();
  const option = (value: "grid" | "list", label: string, icon: "squares-2x2" | "list-bullet") => (
    <label
      className={`btn btn-sm join-item ${view === value ? "btn-active" : "btn-ghost"}`}
      title={label}
    >
      <input
        type="radio"
        name="library-view-mode"
        className="sr-only"
        aria-label={label}
        checked={view === value}
        onChange={() => onChange(value)}
      />
      <Icon name={icon} className="h-4 w-4" />
    </label>
  );
  return (
    <div role="radiogroup" aria-label={t("View mode")} className="join">
      {option("grid", t("Grid"), "squares-2x2")}
      {option("list", t("List"), "list-bullet")}
    </div>
  );
}

/** `poster_fields_menu/1`: toggles stored as the list of enabled keys. */
function PosterFieldsMenu({
  fields,
  onChange,
}: {
  fields: PosterField[];
  onChange: (next: PosterField[]) => void;
}) {
  const t = useT();
  return (
    <div className="dropdown dropdown-end">
      <div className="tooltip tooltip-left" data-tip={t("Poster display")}>
        {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
        <div
          tabIndex={0}
          role="button"
          className="btn btn-square btn-ghost btn-sm"
          aria-label={t("Poster display")}
        >
          <Icon name="adjustments-horizontal" className="h-5 w-5" />
        </div>
      </div>
      <div
        // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors Elixir markup (UI parity)
        tabIndex={0}
        className="dropdown-content z-30 mt-2 max-h-[70vh] w-64 max-w-[calc(100vw-2rem)] overflow-y-auto rounded-box border border-base-300 bg-base-100 p-2 shadow-lg"
      >
        <p className="px-3 pt-1 pb-2 text-xs font-semibold text-base-content/70">
          {t("Show on posters")}
        </p>
        <ul className="menu menu-sm w-full p-0" aria-label={t("Poster fields")}>
          {POSTER_FIELDS.map((key) => (
            <li key={key}>
              <label className="flex items-center justify-between gap-3">
                <span>{posterFieldLabel(t, key)}</span>
                <input
                  type="checkbox"
                  className="toggle toggle-primary toggle-sm"
                  checked={fields.includes(key)}
                  onChange={(e) =>
                    onChange(
                      POSTER_FIELDS.filter((k) =>
                        k === key ? e.target.checked : fields.includes(k),
                      ),
                    )
                  }
                />
              </label>
            </li>
          ))}
        </ul>
        <div className="mt-2 border-t border-base-300 px-1 pt-2">
          <button
            type="button"
            className="btn btn-ghost btn-xs"
            onClick={() => onChange(DEFAULT_POSTER_FIELDS)}
          >
            {t("Reset to default")}
          </button>
        </div>
      </div>
    </div>
  );
}
