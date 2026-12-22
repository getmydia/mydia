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
import { failureReasonLabel } from "../downloads/format";
import { HeroIcon } from "../library/HeroIcon";
import {
  type BlockingDownload,
  type ExistingFilesSummary,
  type IndexerScoreBreakdown,
  type IndexerSearchError,
  type ManualGrabRequest,
  type ManualIndexerProgress,
  type ManualSearchEvent,
  type ManualSearchRequest,
  type ManualSearchResult,
  manualGrab,
  manualSearch,
  type PriorAttempt,
} from "./api";
import {
  formatSize,
  infoPageUrl,
  qualityBadges,
  qualityDescription,
  type SearchResult,
  type Translate,
  termsSummary,
} from "./presentation";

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

function relativeShort(t: Translate, iso: string): string {
  const diff = Math.floor((Date.now() - new Date(iso).getTime()) / 1000);
  if (diff < 60) {
    return t.pt("relative time", "now");
  }
  if (diff < 3600) {
    return t("%{count}m", { count: Math.floor(diff / 60) });
  }
  if (diff < 86_400) {
    return t("%{count}h", { count: Math.floor(diff / 3600) });
  }
  if (diff < 2_592_000) {
    return t("%{count}d", { count: Math.floor(diff / 86_400) });
  }
  if (diff < 31_536_000) {
    return t("%{count}mo", { count: Math.floor(diff / 2_592_000) });
  }
  return t("%{count}y", { count: Math.floor(diff / 31_536_000) });
}

function failedAgoText(t: Translate, ago: string): string {
  if (ago === t.pt("relative time", "now")) {
    return t("Failed just now");
  }
  return t("Failed %{ago} ago", { ago });
}

function priorAttemptReason(t: Translate, attempt: PriorAttempt): string | null {
  if (!attempt.reason) {
    return null;
  }
  if (attempt.kind === "blacklisted") {
    return failureReasonLabel(t, attempt.reason);
  }
  return attempt.reason;
}

function publishedAge(t: Translate, iso: string | null | undefined): string {
  if (!iso) {
    return "—";
  }
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return "—";
  }
  return relativeShort(t, iso);
}

function seederTitle(t: Translate, seeders: number | null | undefined): string {
  if (seeders === null || seeders === undefined) {
    return t("No seeder count (Usenet)");
  }
  return t.nt("%{count} seeder", "%{count} seeders", seeders, { count: seeders });
}

function formatSeeders(seeders: number | null | undefined): string {
  if (seeders === null || seeders === undefined) {
    return "—";
  }
  if (seeders < 10_000) {
    return String(seeders);
  }
  if (seeders < 100_000) {
    return `${Math.floor(seeders / 1_000)}k`;
  }
  if (seeders < 1_000_000) {
    return `${seeders / 1_000}k`;
  }
  return `${seeders / 1_000_000}M`;
}

function scoreValue(value: number): string {
  return String(Math.round(value * 10) / 10);
}

function ScoreBreakdown({
  breakdown,
  row,
}: {
  breakdown: IndexerScoreBreakdown;
  row: ManualSearchResult;
}) {
  const t = useT();
  const hasPenalty =
    breakdown.seeder_penalty < 0 ||
    breakdown.identity_penalty < 0 ||
    row.limit_violation != null ||
    breakdown.limit_violation != null;
  return (
    <div className="mt-2 w-72 max-w-full rounded-box border border-base-300 bg-base-100 p-3 text-left text-xs shadow-lg">
      <dl className="space-y-1">
        <ScoreRow label={t("Resolution")} value={null} score={breakdown.quality} />
        <ScoreRow label={t("Title match")} value={null} score={breakdown.title_match} />
        <ScoreRow label={t("File Size")} value={null} score={breakdown.size} />
      </dl>
      <div className="divider my-1 text-xs opacity-50">{t("Availability")}</div>
      <dl className="space-y-1">
        <ScoreRow
          label={t("Seeders")}
          value={
            row.result.seeders == null
              ? t("No seeder count (Usenet)")
              : seederTitle(t, row.result.seeders)
          }
          score={breakdown.seeders}
        />
        {breakdown.freeleech > 0 && (
          <ScoreRow label={t("Freeleech bonus")} value={null} score={breakdown.freeleech} />
        )}
      </dl>
      {hasPenalty && (
        <>
          <div className="divider my-1 text-xs opacity-50">{t("Penalties")}</div>
          {(row.limit_violation ?? breakdown.limit_violation) && (
            <div className="py-1 text-warning">
              {t("Outside profile limits: %{violation}", {
                violation: row.limit_violation ?? breakdown.limit_violation ?? "",
              })}
            </div>
          )}
          {breakdown.seeder_penalty < 0 && (
            <ScoreRow label={t("Seeder penalty")} value={null} score={breakdown.seeder_penalty} />
          )}
          {breakdown.identity_penalty < 0 && (
            <ScoreRow
              label={t("Identity mismatch")}
              value={null}
              score={breakdown.identity_penalty}
            />
          )}
        </>
      )}
    </div>
  );
}

function ScoreRow({ label, value, score }: { label: string; value: string | null; score: number }) {
  return (
    <div className="flex items-center justify-between gap-2">
      <dt className="min-w-0 truncate">
        {label}
        {value && <span className="ml-1 text-base-content/50">{value}</span>}
      </dt>
      <dd className="font-mono tabular-nums">{scoreValue(score)}</dd>
    </div>
  );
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
        <span className="shrink-0 text-xs text-base-content/60">{formatSize(existing.size)}</span>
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

type SortBy = "quality" | "size" | "seeders" | "date";

function sortRows(rows: ManualSearchResult[], sortBy: SortBy): ManualSearchResult[] {
  const sorted = [...rows];
  switch (sortBy) {
    case "quality":
      return sorted.sort((a, b) => b.score - a.score || a.stream_position - b.stream_position);
    case "size":
      return sorted.sort((a, b) => b.result.size - a.result.size);
    case "seeders":
      return sorted.sort(
        (a, b) =>
          (b.result.seeders ?? Number.NEGATIVE_INFINITY) -
          (a.result.seeders ?? Number.NEGATIVE_INFINITY),
      );
    case "date":
      return sorted.sort(
        (a, b) =>
          new Date(b.result.published_at ?? 0).getTime() -
          new Date(a.result.published_at ?? 0).getTime(),
      );
  }
}

function SortHeader({
  label,
  value,
  sortBy,
  onSort,
}: {
  label: string;
  value: SortBy;
  sortBy: SortBy;
  onSort: (value: SortBy) => void;
}) {
  return (
    <button
      type="button"
      className={`flex cursor-pointer items-center gap-0.5 text-left hover:text-base-content ${
        sortBy === value ? "text-primary" : ""
      }`}
      aria-pressed={sortBy === value}
      onClick={() => onSort(value)}
    >
      {label}
      {sortBy === value && <HeroIcon name="chevron-down-mini" className="h-3 w-3" />}
    </button>
  );
}

function indexerStatusLabel(t: Translate, row: ManualIndexerProgress): string {
  switch (row.status) {
    case "pending":
      return t("searching...");
    case "ok":
      return t.nt(
        "%{count} result · %{duration}ms",
        "%{count} results · %{duration}ms",
        row.result_count,
        { duration: row.duration_ms },
      );
    case "timeout":
      return t("timed out");
    case "error":
      return row.error || t("failed");
  }
}

function IndexerSearchStatus({ indexers }: { indexers: Record<string, ManualIndexerProgress> }) {
  const t = useT();
  const rows = useMemo(
    () => Object.values(indexers).sort((a, b) => a.indexer.localeCompare(b.indexer)),
    [indexers],
  );
  if (rows.length === 0) {
    return null;
  }
  const totalResults = rows
    .filter((row) => row.status === "ok")
    .reduce((sum, row) => sum + row.result_count, 0);
  const done = rows.filter((row) => row.status !== "pending").length;
  const total = rows.length;
  const failed = rows.filter((row) => row.status === "error" || row.status === "timeout").length;
  const searching = done < total;
  return (
    <div id="indexer-search-status" className="mb-4" aria-busy={searching}>
      <details className="collapse collapse-arrow border border-base-300 bg-base-200/50">
        <summary className="collapse-title flex flex-wrap items-center gap-x-2 gap-y-1 text-sm font-medium">
          {searching ? (
            <span
              className="loading loading-spinner loading-xs shrink-0 text-primary"
              aria-hidden="true"
            />
          ) : (
            <HeroIcon name="check-circle" className="h-4 w-4 shrink-0 text-success" />
          )}
          {searching && <span className="sr-only">{t("Searching indexers")}</span>}
          <span>
            {t.nt(
              "%{count} result · %{done}/%{total} indexers",
              "%{count} results · %{done}/%{total} indexers",
              totalResults,
              { done, total },
            )}
          </span>
          {failed > 0 && (
            <span className="badge badge-error badge-sm">
              {t.nt("%{count} failed", "%{count} failed", failed)}
            </span>
          )}
          {searching && (
            <progress className="progress progress-primary h-1 w-full" value={done} max={total} />
          )}
        </summary>
        <div className="collapse-content">
          <ul className="w-full divide-y divide-base-300 text-sm">
            {rows.map((row) => (
              <li
                key={row.indexer_id}
                id={`indexer-status-${row.indexer_id}`}
                className="flex flex-wrap items-center gap-x-2 gap-y-1 py-2"
              >
                {row.status === "pending" ? (
                  <span className="loading loading-spinner loading-xs" />
                ) : row.status === "ok" ? (
                  <HeroIcon name="check-circle" className="h-4 w-4 shrink-0 text-success" />
                ) : row.status === "error" ? (
                  <HeroIcon name="exclamation-triangle" className="h-4 w-4 shrink-0 text-error" />
                ) : (
                  <HeroIcon name="clock" className="h-4 w-4 shrink-0 text-warning" />
                )}
                <span className="min-w-0 flex-1 truncate font-medium">{row.indexer}</span>
                <span className="min-w-0 break-words text-right text-xs opacity-70">
                  {indexerStatusLabel(t, row)}
                </span>
              </li>
            ))}
          </ul>
        </div>
      </details>
    </div>
  );
}

/**
 * A row's live grab state from this dialog (Elixir's `:result_states` flags
 * `:downloading`, `:downloaded`, `:duplicate`, `:grab_failed`), keyed by the
 * release's download URL. It wins over the row's recorded prior attempt.
 */
type RowState =
  | { kind: "grabbing" }
  | { kind: "grabbed" }
  | { kind: "duplicate" }
  | { kind: "failed"; reason: string };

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

type ManualSearchStatus = "idle" | "searching" | "done" | "error";

interface ManualSearchState {
  status: ManualSearchStatus;
  query: string;
  results: ManualSearchResult[];
  indexerErrors: IndexerSearchError[];
  existingFiles: ExistingFilesSummary | null;
  blockingDownloads: BlockingDownload[];
  indexers: Record<string, ManualIndexerProgress>;
  error: string | null;
}

function initialSearchState(query: string): ManualSearchState {
  return {
    status: "idle",
    query,
    results: [],
    indexerErrors: [],
    existingFiles: null,
    blockingDownloads: [],
    indexers: {},
    error: null,
  };
}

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
  const [query, setQuery] = useState(initialQuery);
  const [sortBy, setSortBy] = useState<SortBy>("quality");
  const [downloadError, setDownloadError] = useState<string | null>(null);
  const [rowStates, setRowStates] = useState<Record<string, RowState>>({});
  // Download id => the download URL of the row this dialog grabbed (Elixir's
  // `:grab_rows`): grab events carry only the id. Kept across re-searches.
  const grabRows = useRef(new Map<string, string>());
  // Grab events that arrived before their POST answered (the background task
  // can finish before the response is read), applied once the id is known.
  const earlyGrabEvents = useRef(new Map<string, RowState>());
  const [searchState, setSearchState] = useState<ManualSearchState>(() =>
    initialSearchState(initialQuery),
  );
  const searchAbort = useRef<AbortController | null>(null);
  const searchToken = useRef(0);
  const storedClose = me.data?.preferences?.close_manual_search_after_grab === true;
  const [closeAfterGrab, setCloseAfterGrab] = useState(storedClose);

  useEffect(() => {
    setCloseAfterGrab(storedClose);
  }, [storedClose]);

  const applySearchEvent = (token: number, event: ManualSearchEvent) => {
    if (searchToken.current !== token) {
      return;
    }
    if (event.type === "start") {
      const indexers: Record<string, ManualIndexerProgress> = {};
      for (const entry of event.indexers) {
        indexers[entry.indexer_id] = entry;
      }
      setSearchState((state) => ({
        ...state,
        query: event.query,
        indexers,
        existingFiles: event.existing_files ?? null,
        blockingDownloads: event.blocking_downloads,
        results: [],
      }));
    } else if (event.type === "indexer_result") {
      const entry = event.indexer;
      setSearchState((state) => ({
        ...state,
        indexers: { ...state.indexers, [entry.indexer_id]: entry },
        results: entry.results,
      }));
    }
  };

  const runSearch = (text: string) => {
    const trimmed = text.trim();
    const effective = trimmed === "" ? defaultManualSearchQuery(target) : trimmed;
    searchAbort.current?.abort();
    const controller = new AbortController();
    searchAbort.current = controller;
    const token = ++searchToken.current;
    setDownloadError(null);
    setRowStates({});
    setSearchState({ ...initialSearchState(effective), status: "searching" });
    void manualSearch(
      searchRequest(target, effective),
      (event) => applySearchEvent(token, event),
      controller.signal,
    )
      .then((response) => {
        if (searchToken.current !== token) {
          return;
        }
        setSearchState((state) => ({
          ...state,
          status: "done",
          query: response.query,
          results: response.results,
          indexerErrors: response.indexer_errors,
          existingFiles: response.existing_files ?? null,
          blockingDownloads: response.blocking_downloads,
        }));
      })
      .catch((error: unknown) => {
        if (searchToken.current !== token || controller.signal.aborted) {
          return;
        }
        setSearchState((state) => ({
          ...state,
          status: "error",
          error:
            error instanceof ApiFailure && error.message
              ? error.message
              : t("Search failed unexpectedly"),
        }));
      });
  };

  const grab = useMutation({
    mutationFn: (row: ManualSearchResult) => manualGrab(grabRequest(target, row.result)),
  });

  const startSearch = (text: string) => {
    runSearch(text);
  };

  const started = useRef(false);
  // biome-ignore lint/correctness/useExhaustiveDependencies: run one search when the dialog opens for this target
  useEffect(() => {
    // StrictMode invokes mount effects twice; open one search, as Elixir does.
    if (started.current) {
      return;
    }
    started.current = true;
    runSearch(initialQuery);
    return () => {
      started.current = false;
      searchAbort.current?.abort();
    };
    // Run once when the dialog opens for this target.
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

  const grabRow = (row: ManualSearchResult) => {
    const key = row.result.download_url;
    setDownloadError(null);
    setRowStates((states) => ({ ...states, [key]: { kind: "grabbing" } }));
    grab.mutate(row, {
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
        setDownloadError(t('Could not start download for "%{title}"', { title: row.result.title }));
      },
    });
  };

  const results = searchState.results;
  const sorted = useMemo(() => sortRows(results, sortBy), [results, sortBy]);
  const indexerErrors = searchState.indexerErrors;
  const displayQuery = searchState.query || initialQuery;
  const pending = searchState.status === "searching";
  const pendingUrl = grab.isPending ? grab.variables?.result.download_url : undefined;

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
      <div className="modal-box relative flex max-h-[90vh] max-w-5xl flex-col overflow-hidden p-0">
        <div className="navbar min-h-0 shrink-0 gap-2 border-b border-base-300 px-3 py-2 sm:px-4">
          <div className="min-w-0 flex-1">
            <h3 id="manual-search-title" className="text-lg font-bold leading-tight sm:text-xl">
              {t("Manual Search")}
            </h3>
            <p className="truncate text-sm text-base-content/70">{contextLabel}</p>
          </div>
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
          <form
            id="manual-search-form"
            className="flex items-center gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              startSearch(query);
            }}
          >
            <div className="flex items-center gap-2 text-sm text-base-content/60">
              <HeroIcon name="magnifying-glass" className="h-4 w-4" />
            </div>
            <input
              id="manual-search-query"
              type="text"
              name="search_query"
              value={query}
              onChange={(event) => setQuery(event.target.value)}
              placeholder={t("Enter media title to search...")}
              className="input input-bordered input-sm flex-1"
              aria-label={t("Search")}
              autoComplete="off"
            />
            <button
              type="submit"
              id="manual-search-submit"
              className="btn btn-primary btn-sm"
              disabled={pending}
            >
              {pending ? (
                <span className="loading loading-spinner loading-xs" />
              ) : (
                <HeroIcon name="magnifying-glass" className="h-4 w-4" />
              )}
              {t.pt("search", "Search")}
            </button>
          </form>
          <div className="flex items-center gap-2 text-sm">
            <span className="text-base-content/70">{t("Searching for:")}</span>
            <span className="truncate font-semibold">{displayQuery}</span>
          </div>
          {searchState.existingFiles && <ExistingFiles existing={searchState.existingFiles} />}
        </div>

        <div id="manual-search-results-pane" className="min-h-0 flex-1 overflow-y-auto">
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
          {Object.keys(searchState.indexers).length > 0 && (
            <div className="px-4 pt-3">
              <IndexerSearchStatus indexers={searchState.indexers} />
            </div>
          )}
          {indexerErrors.length > 0 && (
            <div role="alert" className="alert alert-warning mx-4 mb-1 mt-3">
              <HeroIcon name="exclamation-triangle" className="h-5 w-5 shrink-0" />
              <div className="min-w-0 flex-1">
                <p className="font-medium">{t("Some indexers failed")}</p>
                <ul className="list-inside list-disc text-sm">
                  {indexerErrors.map((failure, index) => (
                    // biome-ignore lint/suspicious/noArrayIndexKey: one indexer can report several failures; the list is a read-only snapshot of the search response, so the position is its identity
                    <li key={`${failure.indexer}-${index}`}>
                      {failure.indexer}: {failure.error}{" "}
                      <span className="badge badge-xs">{failure.error_type}</span>
                    </li>
                  ))}
                </ul>
              </div>
            </div>
          )}

          {pending && sorted.length === 0 && (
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

          {searchState.status === "done" && sorted.length === 0 && (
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

          {sorted.length > 0 && (
            <table className="table table-sm" id="manual-search-results">
              <thead className="sticky top-0 z-10 bg-base-100 text-xs">
                <tr>
                  <th className="w-20">
                    <SortHeader
                      label={t("Score")}
                      value="quality"
                      sortBy={sortBy}
                      onSort={setSortBy}
                    />
                  </th>
                  <th>{t("Release")}</th>
                  <th className="w-24">
                    <SortHeader label={t("Size")} value="size" sortBy={sortBy} onSort={setSortBy} />
                  </th>
                  <th className="w-24">
                    <SortHeader
                      label={t("Seeds")}
                      value="seeders"
                      sortBy={sortBy}
                      onSort={setSortBy}
                    />
                  </th>
                  <th className="w-20">
                    <SortHeader label={t("Age")} value="date" sortBy={sortBy} onSort={setSortBy} />
                  </th>
                  <th className="w-36">{t("Indexer")}</th>
                  <th className="w-24">
                    <span className="sr-only">{t("Action")}</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {sorted.map((row) => {
                  const result = row.result;
                  const key = result.download_url;
                  const badges = qualityBadges(result.quality);
                  const infoUrl = infoPageUrl(result.info_url);
                  const state = rowStates[key];
                  const isPendingRow = pendingUrl === key;
                  // A live grab state from this dialog wins over the recorded
                  // prior attempt everywhere in the row.
                  const prior = state ? null : row.prior_attempt;
                  const failedReason = state?.kind === "failed" ? state.reason : null;
                  const priorReason = failedReason || (prior ? priorAttemptReason(t, prior) : null);
                  return (
                    <tr
                      key={`${key}|${result.indexer}|${row.stream_position}`}
                      id={`manual-search-result-${row.stream_position}`}
                    >
                      <td className="align-top">
                        <details className="dropdown">
                          <summary
                            className={[
                              "badge badge-outline cursor-pointer font-bold",
                              row.score >= 80 && "text-success",
                              row.score >= 50 && row.score < 80 && "text-warning",
                              row.score < 50 && "text-error",
                            ]
                              .filter(Boolean)
                              .join(" ")}
                            title={t("Show score breakdown")}
                          >
                            {Math.trunc(row.score)}
                          </summary>
                          <ScoreBreakdown breakdown={row.breakdown} row={row} />
                        </details>
                      </td>
                      <td className="min-w-0 align-top">
                        <div
                          className="mb-1 break-words text-sm font-medium leading-tight"
                          title={result.title}
                        >
                          {result.title}
                        </div>
                        <div className="flex flex-wrap gap-1.5">
                          <span className="badge badge-primary badge-sm">
                            {qualityDescription(result.quality) ?? t("Unknown")}
                          </span>
                          {badges
                            .filter((badge) => badge.text !== result.quality?.resolution)
                            .map((badge) => (
                              <span key={badge.text} className={`badge badge-sm ${badge.color}`}>
                                {badge.text}
                              </span>
                            ))}
                          {result.download_protocol === "nzb" && (
                            <span className="badge badge-info badge-sm">Usenet</span>
                          )}
                          {result.terms && (
                            <span
                              className="badge badge-ghost badge-sm"
                              title={termsSummary(t, result.terms)}
                            >
                              {termsSummary(t, result.terms)}
                            </span>
                          )}
                          {prior && (
                            <span
                              id={`manual-search-prior-${row.stream_position}`}
                              className="badge badge-error badge-outline badge-sm"
                            >
                              {prior.kind === "blacklisted"
                                ? t("Blacklisted")
                                : failedAgoText(t, relativeShort(t, prior.at))}
                            </span>
                          )}
                        </div>
                        {priorReason && (
                          <div className="mt-1 line-clamp-2 text-xs text-error">{priorReason}</div>
                        )}
                        {row.limit_reason && (
                          <div
                            id={`manual-search-limit-${row.stream_position}`}
                            className="mt-1 flex items-center gap-1 text-xs text-warning"
                          >
                            <HeroIcon name="clock" className="h-3.5 w-3.5 shrink-0" />
                            {row.limit_reason}
                          </div>
                        )}
                      </td>
                      <td className="align-top font-mono text-sm">{formatSize(result.size)}</td>
                      <td className="align-top">
                        <span
                          className={[
                            "badge badge-sm",
                            result.seeders == null
                              ? "badge-ghost"
                              : result.seeders >= 50
                                ? "badge-success"
                                : result.seeders >= 10
                                  ? "badge-warning"
                                  : "badge-error badge-outline",
                          ].join(" ")}
                          title={seederTitle(t, result.seeders)}
                        >
                          {result.seeders == null ? "—" : `↑ ${formatSeeders(result.seeders)}`}
                        </span>
                      </td>
                      <td className="align-top text-sm text-base-content/70">
                        {publishedAge(t, result.published_at)}
                      </td>
                      <td className="min-w-0 align-top text-sm">
                        {infoUrl ? (
                          <a
                            href={infoUrl}
                            target="_blank"
                            rel="noopener noreferrer"
                            className="link inline-flex max-w-full items-center gap-1 truncate"
                            title={t("View this release on %{indexer}", {
                              indexer: result.indexer,
                            })}
                          >
                            <span className="truncate">{result.indexer}</span>
                            <HeroIcon
                              name="arrow-top-right-on-square"
                              className="h-3 w-3 shrink-0"
                            />
                          </a>
                        ) : (
                          <span className="block truncate">{result.indexer}</span>
                        )}
                      </td>
                      <td className="align-top">
                        {canGrab &&
                          (state?.kind === "grabbed" ? (
                            <button
                              type="button"
                              className="btn btn-success btn-sm btn-disabled"
                              title={t("Grabbed")}
                              disabled
                            >
                              <HeroIcon name="check" className="h-4 w-4" />
                              <span className="hidden sm:inline">{t("Grabbed")}</span>
                            </button>
                          ) : state?.kind === "duplicate" ? (
                            <button
                              type="button"
                              className="btn btn-ghost btn-sm btn-disabled"
                              title={t("Already downloading")}
                              disabled
                            >
                              <HeroIcon name="check-circle" className="h-4 w-4" />
                              <span className="hidden sm:inline">{t("Already downloading")}</span>
                            </button>
                          ) : state?.kind === "grabbing" || isPendingRow ? (
                            <button
                              type="button"
                              className="btn btn-primary btn-sm btn-disabled"
                              title={t("Grabbing…")}
                              disabled
                            >
                              <span className="loading loading-spinner loading-xs" />
                              <span className="hidden sm:inline">{t("Grabbing…")}</span>
                            </button>
                          ) : state?.kind === "failed" ? (
                            <button
                              type="button"
                              id={`manual-download-${row.stream_position}`}
                              className="btn btn-error btn-sm"
                              title={t("Failed: %{reason} — click to retry", {
                                reason: state.reason,
                              })}
                              disabled={grab.isPending}
                              onClick={() => grabRow(row)}
                            >
                              <HeroIcon name="exclamation-triangle" className="h-4 w-4" />
                              <span className="hidden sm:inline">{t("Failed — retry")}</span>
                            </button>
                          ) : (
                            <button
                              type="button"
                              id={`manual-download-${row.stream_position}`}
                              className="btn btn-primary btn-sm"
                              title={t("Download this release")}
                              disabled={grab.isPending}
                              onClick={() => grabRow(row)}
                            >
                              <HeroIcon name="arrow-down-tray" className="h-4 w-4" />
                              <span className="hidden sm:inline">{t("Download")}</span>
                            </button>
                          ))}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>

        <label
          className="label shrink-0 cursor-pointer justify-end gap-2 border-t border-base-300 px-4 py-2"
          id="close-after-grab-toggle"
          title={t("Close this dialog as soon as a release is grabbed")}
        >
          <span className="text-sm">{t("Close after grabbing")}</span>
          <input
            type="checkbox"
            className="toggle toggle-primary toggle-sm"
            checked={closeAfterGrab}
            onChange={(event) => toggleCloseAfterGrab(event.target.checked)}
          />
        </label>
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop bg-black/50" onClick={onClose} />
    </div>
  );
}
