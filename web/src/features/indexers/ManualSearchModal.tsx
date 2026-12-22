import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../api/client";
import { meQuery, useMe } from "../../app/auth";
import { useEventPayload } from "../../app/events";
import { flash as toastFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { ApiFailure } from "../accounts/adminUi";
import { errorMessage } from "../accounts/messages";
import { type GrabEventTopic, grabEventPayload } from "../downloads/api";
import { HeroIcon } from "../library/HeroIcon";
import { formatFileSize } from "../library/PosterCard";
import {
  type BlockingDownload,
  type ExistingFilesSummary,
  type FileChoice,
  type ManualGrabRequest,
  type ManualIndexerProgress,
  type ManualSearchRequest,
  type ManualSearchResult,
  manualGrab,
  manualSearch,
  retestPausedIndexers,
} from "./api";
import { FileChoiceDialog } from "./manualSearch/FileChoiceDialog";
import { FilterDrawer, SortMenu } from "./manualSearch/FilterControls";
import {
  filterOptions,
  filterRows,
  type ManualFilters,
  NO_FILTERS,
  type SortBy,
  sortRows,
} from "./manualSearch/filters";
import { type Cardigann, IndexerSearchStatus } from "./manualSearch/IndexerSearchStatus";
import { ResultsList, type RowState } from "./manualSearch/Results";
import { errorText, retestFlash, type SearchResult } from "./presentation";

/** Which media item / season / episode the manual search dialog targets. */
export type ManualSearchTarget =
  | { kind: "movie"; mediaItemId: string; title: string; year?: number | null }
  | { kind: "show"; mediaItemId: string; title: string }
  | { kind: "season"; mediaItemId: string; title: string; seasonNumber: number }
  | {
      kind: "episode";
      mediaItemId: string;
      episodeId: string;
      title: string;
      seasonNumber: number;
      episodeNumber: number;
      episodeTitle?: string | null;
    };

export function defaultManualSearchQuery(target: ManualSearchTarget): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  switch (target.kind) {
    case "movie":
      return target.year ? `${target.title} ${target.year}` : target.title;
    case "show":
      return target.title;
    case "season":
      return `${target.title} S${pad(target.seasonNumber)}`;
    case "episode":
      return `${target.title} S${pad(target.seasonNumber)}E${pad(target.episodeNumber)}`;
  }
}

function searchRequest(target: ManualSearchTarget, query: string): ManualSearchRequest {
  return {
    query,
    media_item_id: target.mediaItemId,
    ...(target.kind === "episode" ? { episode_id: target.episodeId } : {}),
    ...(target.kind === "season" ? { season_number: target.seasonNumber } : {}),
  };
}

function grabRequest(target: ManualSearchTarget, result: SearchResult): ManualGrabRequest {
  return {
    result,
    media_item_id: target.mediaItemId,
    ...(target.kind === "episode" ? { episode_id: target.episodeId } : {}),
    ...(target.kind === "season" ? { season_number: target.seasonNumber } : {}),
  };
}

function ExistingFiles({ existing }: { existing: ExistingFilesSummary }) {
  const t = useT();
  if (existing.kind === "season") {
    const quality = [existing.resolution, existing.source, existing.codec]
      .filter(Boolean)
      .join(" ");
    return (
      <div
        id="manual-search-existing"
        className="mt-1 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-sm"
      >
        <HeroIcon name="archive-box" className="h-4 w-4 shrink-0 text-base-content/60" />
        <span className="shrink-0 text-base-content/70">{t("On disk:")}</span>
        <span className="truncate">
          {t("%{on_disk}/%{total} episodes on disk", {
            on_disk: existing.on_disk ?? 0,
            total: existing.total ?? 0,
          })}
          {quality ? ` · ${t("mostly %{quality}", { quality })}` : ""}
        </span>
      </div>
    );
  }
  return (
    <div
      id="manual-search-existing"
      className="mt-1 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-sm"
    >
      <HeroIcon name="archive-box" className="h-4 w-4 shrink-0 text-base-content/60" />
      <span className="shrink-0 text-base-content/70">{t("On disk:")}</span>
      <span
        className="min-w-0 basis-full truncate font-mono text-xs sm:basis-auto"
        title={existing.filename ?? undefined}
      >
        {existing.filename}
      </span>
      {existing.resolution && (
        <span className="badge badge-ghost badge-sm shrink-0">{existing.resolution}</span>
      )}
      {existing.codec && (
        <span className="badge badge-ghost badge-sm shrink-0">{existing.codec}</span>
      )}
      {existing.size != null && (
        <span className="shrink-0 text-xs text-base-content/60">
          {formatFileSize(existing.size)}
        </span>
      )}
      {existing.extra_count > 0 && (
        <span className="shrink-0 text-xs text-base-content/60">
          {t("+%{count} more", { count: existing.extra_count })}
        </span>
      )}
    </div>
  );
}

function BlockingBanner({
  blocking,
  target,
}: {
  blocking: BlockingDownload[];
  target: ManualSearchTarget;
}) {
  const t = useT();
  const first = blocking[0];
  if (!first) {
    return null;
  }
  const more = blocking.length - 1;
  const targeted =
    target.kind === "episode"
      ? t.nt(
          "New grabs for this episode are blocked until it finishes or is removed.",
          "New grabs for this episode are blocked until they finish or are removed.",
          blocking.length,
        )
      : target.kind === "season"
        ? t.nt(
            "New grabs for this season are blocked until it finishes or is removed.",
            "New grabs for this season are blocked until they finish or are removed.",
            blocking.length,
          )
        : t.nt(
            "New grabs for this movie are blocked until it finishes or is removed.",
            "New grabs for this movie are blocked until they finish or are removed.",
            blocking.length,
          );
  return (
    <div id="manual-search-blocking" role="status" className="alert alert-info mx-4 mb-1 mt-3">
      <HeroIcon name="information-circle" className="h-5 w-5 shrink-0" />
      <p className="text-sm">
        <Link
          id="manual-search-blocking-download"
          to="/downloads"
          search={{ download: first.id }}
          className="link font-medium"
        >
          {t("“%{title}”", { title: first.title })}
        </Link>{" "}
        <span>
          {more === 0
            ? t("is already downloading.")
            : t.nt(
                "and %{count} more are already downloading.",
                "and %{count} more are already downloading.",
                more,
                { count: more },
              )}
        </span>{" "}
        <span>{targeted}</span>
      </p>
    </div>
  );
}

/** The row state a `download.grab_*` event leaves (`SearchEvents.handle_grab_*`). */
function rowStateForGrabEvent(topic: GrabEventTopic, reason: string | undefined): RowState {
  switch (topic) {
    case "download.grab_completed":
      return { kind: "grabbed" };
    case "download.grab_failed":
      return { kind: "failed", reason: reason ?? "" };
    case "download.grab_duplicate":
      return { kind: "duplicate" };
  }
}

type ManualSearchStatus = "searching" | "done" | "error";

interface ManualSearchState {
  status: ManualSearchStatus;
  query: string;
  results: ManualSearchResult[];
  existingFiles: ExistingFilesSummary | null;
  blockingDownloads: BlockingDownload[];
  indexers: Record<string, ManualIndexerProgress>;
  cardigann: Cardigann | null;
  profile: boolean;
  /** Whether the client a torrent grab would use can choose files. */
  fileChoice: boolean;
  error: string | null;
}

const SEARCHING: ManualSearchState = {
  status: "searching",
  query: "",
  results: [],
  existingFiles: null,
  blockingDownloads: [],
  indexers: {},
  cardigann: null,
  profile: true,
  fileChoice: false,
  error: null,
};

export function ManualSearchModal({
  target,
  canGrab,
  onClose,
}: {
  target: ManualSearchTarget;
  canGrab: boolean;
  onClose: () => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const me = useMe();
  const initialQuery = defaultManualSearchQuery(target);
  const [filters, setFilters] = useState<ManualFilters>(NO_FILTERS);
  const [sortBy, setSortBy] = useState<SortBy>("quality");
  const [downloadError, setDownloadError] = useState<string | null>(null);
  const [rowStates, setRowStates] = useState<Record<string, RowState>>({});
  // Download id => the download URL of the row this dialog grabbed (Elixir's
  // `:grab_rows`): grab events carry only the id. Kept across re-searches.
  const grabRows = useRef(new Map<string, string>());
  // Grab events that arrived before their POST answered (the background task
  // can finish before the response is read), applied once the id is known.
  const earlyGrabEvents = useRef(new Map<string, RowState>());
  const [searchState, setSearchState] = useState(SEARCHING);
  /** The release whose files the "Choose files…" dialog lists. */
  const [choosing, setChoosing] = useState<ManualSearchResult | null>(null);
  const search = useRef<AbortController | null>(null);
  // The last search or retry to have started. Retries run after it, one at a
  // time, since each sends the results listed so far to be ranked with its own.
  const lastSearch = useRef<Promise<void>>(Promise.resolve());
  const listed = useRef<ManualSearchResult[]>([]);
  const storedClose = me.data?.preferences?.close_manual_search_after_grab === true;
  const [closeAfterGrab, setCloseAfterGrab] = useState(storedClose);

  useEffect(() => {
    setCloseAfterGrab(storedClose);
  }, [storedClose]);

  const showResults = (results: ManualSearchResult[]) => {
    listed.current = results;
    setSearchState((state) => ({ ...state, results }));
  };

  const updateIndexer = (id: string, change: Partial<ManualIndexerProgress>) =>
    setSearchState((state) => {
      const entry = state.indexers[id];
      return entry
        ? { ...state, indexers: { ...state.indexers, [id]: { ...entry, ...change } } }
        : state;
    });

  const runSearch = async (signal: AbortSignal) => {
    try {
      const response = await manualSearch(
        searchRequest(target, initialQuery),
        (event) => {
          if (signal.aborted) {
            return;
          }
          if (event.type === "start") {
            setSearchState((state) => ({
              ...state,
              query: event.query,
              indexers: Object.fromEntries(event.indexers.map((row) => [row.indexer_id, row])),
              cardigann: event.cardigann ?? null,
              profile: event.profile,
              fileChoice: event.file_choice,
              existingFiles: event.existing_files ?? null,
              blockingDownloads: event.blocking_downloads,
            }));
          } else if (event.type === "indexer_result") {
            updateIndexer(event.indexer.indexer_id, event.indexer);
            showResults(event.indexer.results);
          }
        },
        signal,
      );
      if (signal.aborted) {
        return;
      }
      showResults(response.results);
      setSearchState((state) => ({
        ...state,
        status: "done",
        query: response.query,
        existingFiles: response.existing_files ?? null,
        blockingDownloads: response.blocking_downloads,
      }));
    } catch (error) {
      if (!signal.aborted) {
        setSearchState((state) => ({
          ...state,
          status: "error",
          error: errorText(error, t("Search failed unexpectedly")),
        }));
      }
    }
  };

  /** `handle_retry_indexer/3`: searches one indexer again, keeping what the others found. */
  const retryIndexer = async (id: string, retestPaused: boolean, signal: AbortSignal) => {
    if (signal.aborted) {
      return;
    }
    const failed = (error: string) =>
      updateIndexer(id, { status: "error", error, result_count: 0, duration_ms: 0 });
    try {
      if (retestPaused) {
        try {
          const { kind, text } = retestFlash(t, await retestPausedIndexers(id));
          toastFlash(kind, text);
        } catch (error) {
          toastFlash("error", t("Retest failed: %{reason}", { reason: errorText(error, "") }));
        }
      }
      let settled = false;
      const response = await manualSearch(
        {
          ...searchRequest(target, initialQuery),
          indexer_ids: [id],
          known_results: listed.current.map((row) => row.result),
        },
        (event) => {
          if (event.type === "indexer_result" && !signal.aborted) {
            settled = true;
            updateIndexer(id, event.indexer);
          }
        },
        signal,
      );
      if (signal.aborted) {
        return;
      }
      if (settled) {
        showResults(response.results);
      } else {
        failed(t("Retry failed unexpectedly"));
      }
    } catch (error) {
      if (!signal.aborted) {
        failed(
          t("Retry failed: %{reason}", {
            reason: errorText(error, t("Search failed unexpectedly")),
          }),
        );
      }
    }
  };

  const retry = (id: string, retestPaused: boolean) => {
    const signal = search.current?.signal;
    if (!signal) {
      return;
    }
    updateIndexer(id, { status: "pending", error: null, paused: [] });
    lastSearch.current = lastSearch.current.then(() => retryIndexer(id, retestPaused, signal));
  };

  const grab = useMutation({
    mutationFn: ({ row, choice }: { row: ManualSearchResult; choice?: FileChoice }) =>
      manualGrab({ ...grabRequest(target, row.result), ...(choice && { file_choice: choice }) }),
  });

  // biome-ignore lint/correctness/useExhaustiveDependencies: one search when the dialog opens for this target
  useEffect(() => {
    const controller = new AbortController();
    search.current = controller;
    // StrictMode mounts twice in development; the first mount's search never leaves.
    lastSearch.current = Promise.resolve().then(() =>
      controller.signal.aborted ? undefined : runSearch(controller.signal),
    );
    return () => controller.abort();
  }, []);

  const closeMutation = useMutation({
    mutationFn: async (next: boolean) => {
      const { data, error, response } = await api.PATCH("/api/v1/accounts/me/preferences", {
        body: { close_manual_search_after_grab: next },
      });
      if (error || !response.ok) {
        throw new ApiFailure(errorMessage(error), error);
      }
      return (
        (data as { close_manual_search_after_grab?: boolean } | undefined)
          ?.close_manual_search_after_grab ?? next
      );
    },
    onSuccess: (next) => {
      setCloseAfterGrab(next);
      queryClient.setQueryData(meQuery.queryKey, (user) =>
        user
          ? { ...user, preferences: { ...user.preferences, close_manual_search_after_grab: next } }
          : user,
      );
    },
    onError: () => {
      setCloseAfterGrab(storedClose);
      toastFlash("error", t("Could not save preference"));
    },
  });

  const toggleCloseAfterGrab = (next: boolean) => {
    setCloseAfterGrab(next);
    closeMutation.mutate(next);
  };

  // `SearchEvents.handle_grab_completed/failed/duplicate`: a grab another
  // page started has no row here.
  const onGrabEvent = (topic: GrabEventTopic, payload: unknown) => {
    const event = grabEventPayload(payload);
    if (!event) {
      return;
    }
    const next = rowStateForGrabEvent(topic, event.reason);
    const url = grabRows.current.get(event.download_id);
    if (url === undefined) {
      if (grab.isPending) {
        earlyGrabEvents.current.set(event.download_id, next);
      }
      return;
    }
    setRowStates((states) => ({ ...states, [url]: next }));
  };
  useEventPayload("download.grab_completed", (payload) =>
    onGrabEvent("download.grab_completed", payload),
  );
  useEventPayload("download.grab_failed", (payload) =>
    onGrabEvent("download.grab_failed", payload),
  );
  useEventPayload("download.grab_duplicate", (payload) =>
    onGrabEvent("download.grab_duplicate", payload),
  );

  const grabRow = (row: ManualSearchResult, choice?: FileChoice) => {
    const key = row.result.download_url;
    setChoosing(null);
    setDownloadError(null);
    setRowStates((states) => ({ ...states, [key]: { kind: "grabbing" } }));
    grab.mutate(
      { row, choice },
      {
        onSuccess: (outcome) => {
          const id = outcome.download.id;
          grabRows.current.set(id, key);
          const early = earlyGrabEvents.current.get(id);
          earlyGrabEvents.current.clear();
          // The optimistic row is in flight until its `download.grab_*` event.
          setRowStates((states) => ({ ...states, [key]: early ?? { kind: "grabbing" } }));
          void queryClient.invalidateQueries({ queryKey: ["downloads"] });
          void queryClient.invalidateQueries({ queryKey: ["library"] });
          void queryClient.invalidateQueries({ queryKey: ["nav", "downloads-active"] });
          if (closeAfterGrab) {
            toastFlash(
              "info",
              t('Grabbing "%{title}" — progress will appear on this page', {
                title: row.result.title,
              }),
            );
            onClose();
          }
        },
        onError: () => {
          setRowStates((states) => {
            const next = { ...states };
            delete next[key];
            return next;
          });
          setDownloadError(
            t('Could not start download for "%{title}"', { title: row.result.title }),
          );
        },
      },
    );
  };

  const { results } = searchState;
  const rows = useMemo(
    () => sortRows(filterRows(results, filters), sortBy),
    [results, filters, sortBy],
  );
  const options = useMemo(() => filterOptions(results, filters), [results, filters]);
  const displayQuery = searchState.query || initialQuery;
  const pending = searchState.status === "searching";
  const pendingUrl = grab.isPending ? grab.variables?.row.result.download_url : undefined;
  const stateOf = ({ result }: ManualSearchResult): RowState | undefined =>
    rowStates[result.download_url] ??
    (pendingUrl === result.download_url ? { kind: "grabbing" } : undefined);

  const contextLabel = (() => {
    switch (target.kind) {
      case "movie":
      case "show":
        return t("for %{title}", { title: target.title });
      case "season":
        return t("for %{title} - Season %{season}", {
          title: target.title,
          season: target.seasonNumber,
        });
      case "episode":
        return t("for Episode");
    }
  })();

  return (
    <div
      className="modal modal-open"
      id="manual-search-modal"
      role="dialog"
      aria-modal="true"
      aria-labelledby="manual-search-title"
    >
      <div className="modal-box relative flex flex-col overflow-hidden p-0 max-sm:h-dvh max-sm:max-h-none max-sm:w-full max-sm:max-w-none max-sm:rounded-none sm:h-[90vh] sm:max-w-4xl lg:max-w-6xl xl:max-w-[min(120rem,92vw)]">
        <div className="navbar min-h-0 shrink-0 gap-2 border-b border-base-300 px-3 py-2 sm:px-4">
          <div className="min-w-0 flex-1">
            <h3 id="manual-search-title" className="text-lg font-bold leading-tight sm:text-xl">
              {t("Manual Search")}
            </h3>
            <p className="truncate text-sm text-base-content/70">{contextLabel}</p>
          </div>
          <SortMenu sortBy={sortBy} onSort={setSortBy} />
          <button
            type="button"
            id="manual-search-close"
            onClick={onClose}
            className="btn btn-circle btn-ghost btn-sm"
            aria-label={t("Close")}
          >
            <HeroIcon name="x-mark" className="h-5 w-5" />
          </button>
        </div>

        <div className="shrink-0 space-y-1 border-b border-base-300 px-3 py-2 sm:px-4">
          <div className="flex items-center gap-2 text-sm">
            <HeroIcon name="magnifying-glass" className="h-4 w-4 text-base-content/60" />
            <span className="text-base-content/70">{t("Searching for:")}</span>
            <span className="truncate font-semibold">{displayQuery}</span>
          </div>
          {searchState.existingFiles && <ExistingFiles existing={searchState.existingFiles} />}
        </div>

        {/* As soon as one indexer has answered, so results can be narrowed while others still
            search; on the unfiltered results, or a filter matching nothing would hide itself. */}
        <FilterDrawer
          visible={results.length > 0 || !pending}
          filters={filters}
          options={options}
          resultCount={rows.length}
          closeAfterGrab={closeAfterGrab}
          onChange={setFilters}
          onCloseAfterGrab={toggleCloseAfterGrab}
        >
          {downloadError && (
            <div
              role="alert"
              id="manual-search-download-error"
              className="alert alert-error mx-4 mb-1 mt-3"
            >
              <HeroIcon name="exclamation-circle" className="h-5 w-5 shrink-0" />
              <span className="text-sm">{downloadError}</span>
            </div>
          )}
          {searchState.status === "error" && searchState.error && (
            <div role="alert" id="manual-search-error" className="alert alert-error mx-4 mb-1 mt-3">
              <HeroIcon name="exclamation-circle" className="h-5 w-5 shrink-0" />
              <span className="text-sm">
                {t("Search failed: %{reason}", { reason: searchState.error })}
              </span>
            </div>
          )}
          {searchState.blockingDownloads.length > 0 && (
            <BlockingBanner blocking={searchState.blockingDownloads} target={target} />
          )}
          <div className="px-4 pt-3">
            <IndexerSearchStatus
              indexers={Object.values(searchState.indexers)}
              cardigann={searchState.cardigann}
              onRetry={canGrab ? retry : undefined}
            />
          </div>

          {pending && rows.length === 0 && (
            <div
              id="manual-search-loading-state"
              className="flex flex-col items-center justify-center py-16"
            >
              <span className="loading loading-spinner loading-lg mb-4 text-primary" />
              <h3 className="mb-2 text-xl font-semibold text-base-content/70">
                {t("Searching across indexers...")}
              </h3>
              <p className="text-base-content/50">{t("This may take a few seconds")}</p>
            </div>
          )}

          {searchState.status === "done" && results.length === 0 && (
            <div className="flex flex-col items-center justify-center px-4 py-16 text-center">
              <HeroIcon name="exclamation-circle" className="mb-4 h-16 w-16 text-base-content/20" />
              <h3 className="mb-2 text-xl font-semibold text-base-content/70">
                {t("No Results Found")}
              </h3>
              <p className="mb-4 max-w-sm text-base-content/50">
                {t('We couldn\'t find any releases matching "%{query}"', { query: displayQuery })}
              </p>
              <div className="text-sm text-base-content/60">
                <p>{t("Try different keywords, adjusting filters, or checking your indexers.")}</p>
              </div>
            </div>
          )}

          {!pending && rows.length === 0 && results.length > 0 && (
            <div
              id="manual-search-empty-filtered"
              className="flex flex-col items-center justify-center px-4 py-16 text-center"
            >
              <HeroIcon name="funnel" className="mb-4 h-14 w-14 text-base-content/20" />
              <h3 className="mb-2 text-lg font-semibold text-base-content/70">
                {t("No releases match these filters")}
              </h3>
              <button
                type="button"
                id="manual-search-empty-clear"
                className="btn btn-primary btn-sm"
                onClick={() => setFilters(NO_FILTERS)}
              >
                {t("Clear filters")}
              </button>
            </div>
          )}

          {rows.length > 0 && (
            <ResultsList
              rows={rows}
              profile={searchState.profile}
              sortBy={sortBy}
              onSort={setSortBy}
              stateOf={stateOf}
              canGrab={canGrab}
              grabDisabled={grab.isPending}
              fileChoice={searchState.fileChoice}
              onGrab={(row) => grabRow(row)}
              onChooseFiles={setChoosing}
            />
          )}
        </FilterDrawer>
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop bg-black/50" onClick={onClose} />
      {choosing && (
        <FileChoiceDialog
          title={choosing.result.title}
          request={grabRequest(target, choosing.result)}
          onConfirm={(choice) => grabRow(choosing, choice)}
          onAuto={() => grabRow(choosing)}
          onDuplicate={() =>
            setRowStates((states) => ({
              ...states,
              [choosing.result.download_url]: { kind: "duplicate" },
            }))
          }
          onClose={() => setChoosing(null)}
        />
      )}
    </div>
  );
}
