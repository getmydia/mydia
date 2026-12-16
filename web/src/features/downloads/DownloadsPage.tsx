import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { type FormEvent, type ReactNode, useEffect, useMemo, useState } from "react";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  type DownloadView,
  type DownloadViewFilter,
  type RetryKind,
  clearCompleted,
  dismissDownload,
  downloadsKeys,
  downloadsListQuery,
  pauseDownload,
  rejectDownload,
  removeDownload,
  resumeDownload,
  retryDownload,
  retryRemoval,
} from "./api";
import {
  displayStatus,
  failureReasonLabel,
  formatDateTime,
  formatEta,
  formatFileSize,
  formatNextRetry,
  formatProgress,
  progressValue,
  formatRatio,
  formatSpeed,
  importIssue,
  importIssueLabel,
  isRemoving,
  rowState,
  softStalled,
  statusLabel,
  summaryOf,
} from "./format";
import type { Translate } from "./format";

const STATUS_FILTERS = ["downloading", "stalled", "paused", "queued", "importing"] as const;
type StatusFilter = (typeof STATUS_FILTERS)[number] | "";

const SORT_OPTIONS = {
  active: [
    ["added_desc", "Newest first"],
    ["added_asc", "Oldest first"],
    ["name_asc", "Name (A-Z)"],
    ["name_desc", "Name (Z-A)"],
    ["status_asc", "Status"],
    ["size_desc", "Size (largest)"],
    ["size_asc", "Size (smallest)"],
    ["progress_desc", "Progress (most)"],
    ["progress_asc", "Progress (least)"],
    ["dlspeed_desc", "Download speed"],
    ["eta_asc", "ETA (soonest)"],
  ],
  imported: [
    ["added_desc", "Newest first"],
    ["added_asc", "Oldest first"],
    ["name_asc", "Name (A-Z)"],
    ["name_desc", "Name (Z-A)"],
    ["status_asc", "Status"],
    ["size_desc", "Size (largest)"],
    ["size_asc", "Size (smallest)"],
    ["ratio_desc", "Ratio (highest)"],
    ["ratio_asc", "Ratio (lowest)"],
    ["ulspeed_desc", "Upload speed"],
    ["imported_desc", "Imported (newest)"],
    ["imported_asc", "Imported (oldest)"],
  ],
  all: [
    ["added_desc", "Newest first"],
    ["added_asc", "Oldest first"],
    ["name_asc", "Name (A-Z)"],
    ["name_desc", "Name (Z-A)"],
    ["status_asc", "Status"],
    ["size_desc", "Size (largest)"],
    ["size_asc", "Size (smallest)"],
    ["progress_desc", "Progress (most)"],
    ["progress_asc", "Progress (least)"],
    ["dlspeed_desc", "Download speed"],
    ["eta_asc", "ETA (soonest)"],
    ["ratio_desc", "Ratio (highest)"],
    ["ratio_asc", "Ratio (lowest)"],
    ["ulspeed_desc", "Upload speed"],
    ["imported_desc", "Imported (newest)"],
    ["imported_asc", "Imported (oldest)"],
  ],
} as const;

const STATUS_RANK: Record<string, number> = {
  downloading: 0,
  checking: 1,
  queued: 2,
  paused: 3,
  stalled: 4,
  seeding: 5,
  completed: 6,
  imported: 7,
  cancelled: 8,
  failed: 9,
  missing: 10,
  unknown: 11,
};

function isActiveRow(download: DownloadView): boolean {
  return (
    download.imported_at == null &&
    ["downloading", "seeding", "checking", "paused", "queued", "grabbing"].includes(download.status)
  );
}

function sortRows(rows: DownloadView[], sortBy: string): DownloadView[] {
  const copy = [...rows];
  const compare = (a: string | number, b: string | number) => (a < b ? -1 : a > b ? 1 : 0);
  switch (sortBy) {
    case "added_asc":
      return copy.sort((a, b) => compare(a.inserted_at, b.inserted_at));
    case "name_asc":
      return copy.sort((a, b) => compare(a.title.toLowerCase(), b.title.toLowerCase()));
    case "name_desc":
      return copy.sort((a, b) => compare(b.title.toLowerCase(), a.title.toLowerCase()));
    case "status_asc":
      return copy.sort((a, b) => {
        const rank = (d: DownloadView) => STATUS_RANK[rowState(d) ?? d.status] ?? 99;
        return rank(a) - rank(b);
      });
    case "size_desc":
      return copy.sort((a, b) => b.size - a.size);
    case "size_asc":
      return copy.sort((a, b) => a.size - b.size);
    case "progress_desc":
      return copy.sort((a, b) => b.progress - a.progress);
    case "progress_asc":
      return copy.sort((a, b) => a.progress - b.progress);
    case "dlspeed_desc":
      return copy.sort((a, b) => b.download_speed - a.download_speed);
    case "ulspeed_desc":
      return copy.sort((a, b) => b.upload_speed - a.upload_speed);
    case "ratio_desc":
      return copy.sort((a, b) => b.ratio - a.ratio);
    case "ratio_asc":
      return copy.sort((a, b) => a.ratio - b.ratio);
    case "eta_asc":
      return copy.sort((a, b) => (a.eta ?? Number.MAX_SAFE_INTEGER) - (b.eta ?? Number.MAX_SAFE_INTEGER));
    case "imported_desc":
      return copy.sort((a, b) => compare(b.imported_at ?? b.inserted_at, a.imported_at ?? a.inserted_at));
    case "imported_asc":
      return copy.sort((a, b) => compare(a.imported_at ?? a.inserted_at, b.imported_at ?? b.inserted_at));
    default:
      return copy.sort((a, b) => compare(b.inserted_at, a.inserted_at));
  }
}

function metadataValue(metadata: unknown, key: string): unknown {
  return metadata && typeof metadata === "object" ? (metadata as Record<string, unknown>)[key] : undefined;
}

function showValue(value: unknown): string | null {
  if (value === null || value === undefined || value === false || value === "") return null;
  if (typeof value === "string" || typeof value === "number") return String(value);
  return JSON.stringify(value);
}

function failureMessage(e: unknown, fallback: string): string {
  return e instanceof ApiFailure && e.message ? e.message : fallback;
}

export function DownloadsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [view, setView] = useState<DownloadViewFilter>("active");
  const [search, setSearch] = useState("");
  const [clientFilter, setClientFilter] = useState("");
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("");
  const [sortBy, setSortBy] = useState("added_desc");
  const [detailId, setDetailId] = useState<string | null>(null);
  const [removeConfirm, setRemoveConfirm] = useState<{
    download: DownloadView;
    kind: "cancel" | "clear";
    deleteFiles: boolean;
  } | null>(null);
  const [rejectTarget, setRejectTarget] = useState<DownloadView | null>(null);
  const [dismissTarget, setDismissTarget] = useState<DownloadView | null>(null);
  const [clearOpen, setClearOpen] = useState(false);
  const [clearDeleteFiles, setClearDeleteFiles] = useState(false);
  const [flash, setFlash] = useState<Flash | null>(null);

  useEffect(() => {
    document.title = `${t("Downloads")} · Mydia`;
  }, [t]);

  const query = useQuery(downloadsListQuery("all"));
  const allRows = query.data ?? [];
  const refresh = () => queryClient.invalidateQueries({ queryKey: downloadsKeys.lists() });

  const dirtyFlash = (kind: Flash["kind"], text: string) => setFlash({ kind, text });

  const actionError = (e: unknown, fallback: string) => {
    const message = e instanceof ApiFailure ? e.message : "";
    if (message === "Download not found") dirtyFlash("error", t("That download no longer exists."));
    else if (message === "removal_in_progress") dirtyFlash("info", t("The last removal attempt is still finishing. Try again shortly."));
    else if (message === "already_imported") dirtyFlash("error", t("That download was already imported"));
    else dirtyFlash("error", fallback);
  };

  const pause = useMutation({
    mutationFn: pauseDownload,
    onSuccess: () => {
      dirtyFlash("info", t("Download paused"));
      void refresh();
    },
    onError: (e) => actionError(e, t("Failed to pause download: %{reason}", { reason: failureMessage(e, "unknown") })),
  });

  const resume = useMutation({
    mutationFn: resumeDownload,
    onSuccess: () => {
      dirtyFlash("info", t("Download resumed"));
      void refresh();
    },
    onError: (e) => actionError(e, t("Failed to resume download: %{reason}", { reason: failureMessage(e, "unknown") })),
  });

  const remove = useMutation({
    mutationFn: (vars: { id: string; kind: "cancel" | "clear"; deleteFiles: boolean }) =>
      removeDownload(vars.id, vars.kind, vars.deleteFiles),
    onSuccess: (_, vars) => {
      dirtyFlash("info", vars.kind === "cancel" ? t("Cancelling the download") : t("Download cleared"));
      setRemoveConfirm(null);
      void refresh();
    },
    onError: (e) => {
      setRemoveConfirm(null);
      actionError(e, t("Could not start removing that download"));
      void refresh();
    },
  });

  const retry = useMutation({
    mutationFn: (vars: { id: string; kind: RetryKind }) => retryDownload(vars.id, vars.kind),
    onSuccess: (_, vars) => {
      dirtyFlash("info", vars.kind === "import" ? t("Import retry initiated") : t("Download re-initiated"));
      void refresh();
    },
    onError: (e, vars) => {
      if (vars.kind === "import") {
        dirtyFlash("error", t("Failed to retry import"));
      } else if (e instanceof ApiFailure && e.message === "already_imported") {
        dirtyFlash("error", t("That download was already imported"));
      } else {
        dirtyFlash("error", t("Failed to retry download: %{reason}", { reason: failureMessage(e, "unknown") }));
      }
      void refresh();
    },
  });

  const retryRemove = useMutation({
    mutationFn: retryRemoval,
    onSuccess: () => {
      void refresh();
    },
    onError: (e) => {
      actionError(e, t("Could not start removing that download"));
      void refresh();
    },
  });

  const reject = useMutation({
    mutationFn: rejectDownload,
    onSuccess: (_, id) => {
      dirtyFlash(
        "info",
        allRows.find((row) => row.id === id)?.indexer
          ? t("Release blacklisted. Mydia is removing it and will search again.")
          : t("Mydia is removing the download and will search again."),
      );
      setRejectTarget(null);
      if (detailId === id) setDetailId(null);
      void refresh();
    },
    onError: (e) => {
      setRejectTarget(null);
      actionError(e, t("Failed to reject the release."));
      void refresh();
    },
  });

  const dismiss = useMutation({
    mutationFn: dismissDownload,
    onSuccess: (_, id) => {
      dirtyFlash("info", t("Download removed from history"));
      setDismissTarget(null);
      if (detailId === id) setDetailId(null);
      void refresh();
    },
    onError: (e) => {
      setDismissTarget(null);
      actionError(e, t("Failed to dismiss download"));
      void refresh();
    },
  });

  const clear = useMutation({
    mutationFn: clearCompleted,
    onSuccess: (count, deleteFiles) => {
      dirtyFlash(
        "info",
        deleteFiles
          ? t.nt(
              "Clearing %{count} completed download and deleting its files from disk",
              "Clearing %{count} completed downloads and deleting their files from disk",
              count,
              { count },
            )
          : t.nt("Clearing %{count} completed download", "Clearing %{count} completed downloads", count, {
              count,
            }),
      );
      setClearOpen(false);
      setClearDeleteFiles(false);
      void refresh();
    },
    onError: (e) => {
      dirtyFlash("error", failureMessage(e, t("An error occurred")));
      setClearOpen(false);
      setClearDeleteFiles(false);
      void refresh();
    },
  });

  const activeRows = useMemo(() => allRows.filter(isActiveRow), [allRows]);
  const viewRows = useMemo(() => {
    if (view === "active") return activeRows;
    if (view === "imported") return allRows.filter((row) => row.imported_at != null);
    return allRows;
  }, [allRows, activeRows, view]);

  const clientOptions = useMemo(() => {
    const names = new Set<string>();
    for (const row of allRows) if (row.download_client) names.add(row.download_client);
    return [...names].sort();
  }, [allRows]);

  const filteredRows = useMemo(() => {
    const needle = search.trim().toLowerCase();
    const filtered = viewRows.filter((row) => {
      if (needle && !row.title.toLowerCase().includes(needle)) return false;
      if (clientFilter && row.download_client !== clientFilter) return false;
      if (view === "active" && statusFilter && rowState(row) !== statusFilter) return false;
      return true;
    });
    return sortRows(filtered, sortBy);
  }, [viewRows, view, search, clientFilter, statusFilter, sortBy]);

  const summary = useMemo(() => summaryOf(activeRows), [activeRows]);
  const clearableCount = useMemo(
    () => allRows.filter((row) => row.imported_at != null && row.removal_requested_at == null).length,
    [allRows],
  );
  const detailDownload = detailId ? (allRows.find((row) => row.id === detailId) ?? null) : null;
  const filtersActive = Boolean(search.trim() || clientFilter || (view === "active" && statusFilter));

  const switchView = (next: DownloadViewFilter) => {
    setView(next);
    setSortBy("added_desc");
    if (next !== "active") setStatusFilter("");
  };

  const clearFilters = () => {
    setSearch("");
    setClientFilter("");
    setStatusFilter("");
  };

  const filterChips: { key: string; label: string; clear: () => void }[] = [];
  if (search.trim()) {
    filterChips.push({
      key: "q",
      label: `"${search.trim()}"`,
      clear: () => setSearch(""),
    });
  }
  if (clientFilter) {
    filterChips.push({
      key: "client",
      label: t("Client: %{client}", { client: clientFilter }),
      clear: () => setClientFilter(""),
    });
  }
  if (view === "active" && statusFilter) {
    filterChips.push({
      key: "status",
      label: t("Status: %{status}", { status: statusLabel(t, statusFilter) }),
      clear: () => setStatusFilter(""),
    });
  }

  const emptyState = (() => {
    if (filtersActive) {
      return {
        title: t("No downloads match"),
        description: t("Try a different search or clear the filters."),
        clear: true,
      };
    }
    if (view === "imported") {
      return {
        title: t("No imported downloads"),
        description: t("Imported downloads that are still seeding will appear here"),
        clear: false,
      };
    }
    if (view === "all") {
      return {
        title: t("No downloads"),
        description: t("Nothing is downloading and nothing imported is still in your clients"),
        clear: false,
      };
    }
    return {
      title: t("Queue is empty"),
      description: t("No downloads currently in progress"),
      clear: false,
    };
  })();

  const actionsFor = (download: DownloadView, context: "row" | "drawer") => {
    if (isRemoving(download)) return null;
    const issue = importIssue(download);
    const queue = download.imported_at == null;
    const failed = ["failed", "missing"].includes(download.status) || issue != null;
    const stalled = softStalled(download);
    return (
      <div className="flex flex-wrap items-center justify-end gap-1" id={`${context}-actions-${download.id}`}>
        {context === "row" && (
          <button
            type="button"
            className="btn btn-ghost btn-xs"
            id={`download-details-${download.id}`}
            onClick={() => setDetailId(download.id)}
          >
            {t("Details")}
          </button>
        )}
        {queue && (
          <>
            {download.status === "paused" ? (
              <button
                type="button"
                className="btn btn-ghost btn-xs"
                id={`${context}-resume-${download.id}`}
                disabled={resume.isPending}
                onClick={() => resume.mutate(download.id)}
              >
                {t("Resume download")}
              </button>
            ) : (
              <button
                type="button"
                className="btn btn-ghost btn-xs"
                id={`${context}-pause-${download.id}`}
                disabled={pause.isPending}
                onClick={() => pause.mutate(download.id)}
              >
                {t("Pause download")}
              </button>
            )}
            <button
              type="button"
              className="btn btn-ghost btn-xs text-error"
              id={`${context}-cancel-${download.id}`}
              onClick={() =>
                setRemoveConfirm({ download, kind: "cancel", deleteFiles: true })
              }
            >
              {t("Cancel download")}
            </button>
            {issue != null && (
              <button
                type="button"
                className="btn btn-ghost btn-xs"
                id={`${context}-retry-import-${download.id}`}
                disabled={retry.isPending}
                onClick={() => retry.mutate({ id: download.id, kind: "import" })}
              >
                {t("Retry import")}
              </button>
            )}
            {(issue != null || failed || stalled) && (
              <button
                type="button"
                className="btn btn-ghost btn-xs"
                id={`${context}-regrab-${download.id}`}
                disabled={retry.isPending}
                onClick={() => retry.mutate({ id: download.id, kind: "regrab" })}
              >
                {t("Retry")}
              </button>
            )}
            {(failed || stalled || context === "drawer") && (
              <button
                type="button"
                className="btn btn-warning btn-xs"
                id={`${context}-reject-${download.id}`}
                onClick={() => setRejectTarget(download)}
              >
                {t("Reject release")}
              </button>
            )}
          </>
        )}
        {!queue && (
          <button
            type="button"
            className="btn btn-ghost btn-xs text-error"
            id={`${context}-clear-${download.id}`}
            onClick={() => setRemoveConfirm({ download, kind: "clear", deleteFiles: true })}
          >
            {t("Clear completed download")}
          </button>
        )}
        {download.removal_error && (
          <button
            type="button"
            className="btn btn-warning btn-xs"
            id={`${context}-retry-removal-${download.id}`}
            disabled={retryRemove.isPending}
            onClick={() => retryRemove.mutate(download.id)}
          >
            {t("Retry removal")}
          </button>
        )}
        {(failed || !queue || context === "drawer" || !download.download_client) && (
          <button
            type="button"
            className="btn btn-ghost btn-xs"
            id={`${context}-dismiss-${download.id}`}
            onClick={() => setDismissTarget(download)}
          >
            {t("Dismiss")}
          </button>
        )}
      </div>
    );
  };

  const sortOptions = SORT_OPTIONS[view];

  return (
    <div className="flex flex-col">
      <div className="mb-6 flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div>
          <h1 className="text-3xl font-bold">{t("Downloads")}</h1>
          <p className="mt-1 text-base-content/70">{t("Monitor active downloads and troubleshoot issues")}</p>
        </div>
        <div className="flex flex-wrap gap-2">
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            id="downloads-refresh"
            disabled={query.isFetching}
            onClick={() => void query.refetch()}
          >
            <Icon name="arrow-path" className="h-4 w-4" />
            {t("Refresh")}
          </button>
          <button
            type="button"
            className="btn btn-ghost btn-sm"
            id="downloads-clear-completed"
            onClick={() => {
              setClearDeleteFiles(false);
              setClearOpen(true);
            }}
          >
            <Icon name="trash" className="h-4 w-4" />
            {t("Clear completed…")}
          </button>
        </div>
      </div>

      <FlashBanner flash={flash} />

      {summary.active > 0 && (
        <div id="downloads-stats" className="stats stats-vertical mb-4 w-full bg-base-100 shadow sm:stats-horizontal">
          <div className="stat py-3">
            <div className="stat-figure text-primary">
              <Icon name="arrow-down-tray" className="h-6 w-6" />
            </div>
            <div className="stat-title">{t.pt("download", "Active")}</div>
            <div className="stat-value text-2xl tabular-nums">{summary.active}</div>
            <div className={summary.stalled > 0 ? "stat-desc text-warning" : "stat-desc"}>
              {summary.stalled > 0
                ? t.nt("%{count} stalled", "%{count} stalled", summary.stalled, { count: summary.stalled })
                : t("in the queue")}
            </div>
          </div>
          <div className="stat py-3">
            <div className="stat-figure text-info">
              <Icon name="arrow-down" className="h-6 w-6" />
            </div>
            <div className="stat-title">{t.pt("download speed", "Download")}</div>
            <div className="stat-value text-2xl tabular-nums">{formatSpeed(summary.downloadSpeed)}</div>
          </div>
          <div className="stat py-3">
            <div className="stat-figure text-success">
              <Icon name="arrow-up-circle" className="h-6 w-6" />
            </div>
            <div className="stat-title">{t.pt("upload speed", "Upload")}</div>
            <div className="stat-value text-2xl tabular-nums">{formatSpeed(summary.uploadSpeed)}</div>
          </div>
          <div className="stat py-3">
            <div className="stat-figure text-secondary">
              <Icon name="circle-stack" className="h-6 w-6" />
            </div>
            <div className="stat-title">{t("Remaining")}</div>
            <div className="stat-value text-2xl tabular-nums">{formatFileSize(summary.remainingBytes)}</div>
            <div className="stat-desc">
              {summary.etaSeconds !== null
                ? t("done in %{eta}", { eta: formatEta(t, summary.etaSeconds) })
                : t("no estimate")}
            </div>
          </div>
        </div>
      )}

      <div id="downloads-tabs" className="tabs tabs-lift">
        {(["active", "imported", "all"] as const).map((value) => (
          <button
            key={value}
            type="button"
            id={`downloads-view-${value}`}
            className={`tab gap-1.5 ${view === value ? "tab-active" : ""}`}
            aria-pressed={view === value}
            onClick={() => switchView(value)}
          >
            {value === "active"
              ? t.pt("download", "Active")
              : value === "imported"
                ? t.pt("download", "Imported")
                : t("All")}
            {value === "active" && activeRows.some(softStalled) && (
              <span className="status status-warning" aria-label={t("Some downloads are stalled")} />
            )}
          </button>
        ))}
        <div className="tab-content border-base-300 bg-base-100 p-3 sm:p-4">
          <div id="downloads-toolbar" className="mb-3 flex flex-wrap items-center gap-2">
            <form
              id="downloads-filter-form"
              className="flex flex-wrap items-center gap-2"
              onSubmit={(e: FormEvent) => e.preventDefault()}
            >
              <label className="input input-sm w-full sm:w-72">
                <Icon name="magnifying-glass" className="h-4 w-4 opacity-50" />
                <input
                  id="downloads-search"
                  type="search"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder={t("Search downloads")}
                  aria-label={t("Search downloads")}
                  autoComplete="off"
                  className="grow"
                />
              </label>
              {clientOptions.length > 1 && (
                <select
                  id="downloads-client-filter"
                  className="select select-sm w-full sm:w-auto"
                  aria-label={t("Download client")}
                  value={clientFilter}
                  onChange={(e) => setClientFilter(e.target.value)}
                >
                  <option value="">{t("All clients")}</option>
                  {clientOptions.map((name) => (
                    <option key={name} value={name}>
                      {name}
                    </option>
                  ))}
                </select>
              )}
              {view === "active" && (
                <div id="downloads-status-filter" className="filter">
                  <button
                    type="button"
                    className={`btn btn-sm ${statusFilter === "" ? "btn-active" : ""}`}
                    aria-pressed={statusFilter === ""}
                    onClick={() => setStatusFilter("")}
                  >
                    {t("All")}
                  </button>
                  {STATUS_FILTERS.map((status) => (
                    <button
                      key={status}
                      type="button"
                      id={`downloads-status-${status}`}
                      className={`btn btn-sm ${statusFilter === status ? "btn-active" : ""}`}
                      aria-pressed={statusFilter === status}
                      onClick={() => setStatusFilter(status)}
                    >
                      {statusLabel(t, status)}
                    </button>
                  ))}
                </div>
              )}
            </form>
            <select
              id="downloads-sort"
              className="select select-sm sm:ml-auto"
              aria-label={t("Sort downloads")}
              value={sortBy}
              onChange={(e) => setSortBy(e.target.value)}
            >
              {sortOptions.map(([value, label]) => (
                <option key={value} value={value}>
                  {t(label)}
                </option>
              ))}
            </select>
          </div>

          {filtersActive && (
            <div id="downloads-active-filters" className="mb-3 flex flex-wrap items-center gap-2">
              {filterChips.map((chip) => (
                <span key={chip.key} className="badge badge-outline badge-sm gap-1">
                  {chip.label}
                  <button
                    type="button"
                    className="btn btn-circle btn-ghost btn-xs -me-1 size-4 opacity-60 hover:opacity-100"
                    aria-label={t("Remove filter %{filter}", { filter: chip.label })}
                    onClick={chip.clear}
                  >
                    ×
                  </button>
                </span>
              ))}
              <button type="button" className="btn btn-link btn-xs" id="downloads-clear-filters" onClick={clearFilters}>
                {t.pt("filters", "Clear filters")}
              </button>
            </div>
          )}

          {query.isLoading && <p className="py-8 text-center text-base-content/60">{t("Loading downloads…")}</p>}

          {query.isError && (
            <div role="alert" className="alert alert-error mb-4">
              <span>{t("Failed to load downloads")}</span>
              <button type="button" className="btn btn-sm" onClick={() => void query.refetch()}>
                {t("Retry")}
              </button>
            </div>
          )}

          {!query.isLoading && !query.isError && filteredRows.length === 0 && (
            <div id="downloads-empty-state" className="flex flex-col items-center justify-center py-16 text-center">
              <Icon name={filtersActive ? "funnel" : "arrow-down-tray"} className="mb-4 h-16 w-16 text-base-content/30" />
              <h3 className="mb-2 text-xl font-semibold text-base-content/70">{emptyState.title}</h3>
              <p className="text-base-content/50">{emptyState.description}</p>
              {emptyState.clear && (
                <button type="button" className="btn btn-primary btn-sm mt-4" id="downloads-empty-clear-filters" onClick={clearFilters}>
                  {t.pt("filters", "Clear filters")}
                </button>
              )}
            </div>
          )}

          {!query.isLoading && !query.isError && filteredRows.length > 0 && (
            <ul id="downloads-list" className="list">
              {filteredRows.map((download) => {
                const badge = displayStatus(t, download);
                const issue = importIssue(download);
                const removing = isRemoving(download);
                const isQueue = download.imported_at == null;
                return (
                  <li
                    key={download.id}
                    id={`download-${download.id}`}
                    className={`list-row items-center gap-3 py-3 transition-colors hover:bg-base-300/40 ${removing ? "opacity-60" : ""}`}
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex min-w-0 flex-wrap items-center gap-2">
                        <span className={`badge badge-sm ${badge.badgeClass}`}>{badge.label}</span>
                        {download.media_item_id ? (
                          <Link
                            to={`/media/${download.media_item_id}`}
                            className="min-w-0 truncate text-sm font-medium link link-hover"
                          >
                            {download.title}
                          </Link>
                        ) : (
                          <span className="min-w-0 truncate text-sm font-medium">{download.title}</span>
                        )}
                        {download.indexer && (
                          <span className="badge badge-ghost badge-sm">{download.indexer}</span>
                        )}
                        {download.download_client && (
                          <span className="badge badge-ghost badge-sm gap-1">
                            <Icon name="server" className="h-3 w-3" />
                            {download.download_client}
                          </span>
                        )}
                        {removing && (
                          <span className="badge badge-ghost badge-xs gap-1" id={`removing-${download.id}`}>
                            <span className="loading loading-spinner loading-xs" />
                            {t("Removing…")}
                          </span>
                        )}
                        {download.match_status === "unresolved_files" && (
                          <span className="badge badge-warning badge-xs">{t("Unresolved files")}</span>
                        )}
                      </div>

                      {issue != null && (
                        <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-xs text-error">
                          <Icon name="exclamation-triangle" className="h-3 w-3 shrink-0" />
                          <span className="truncate">
                            {`${importIssueLabel(t, issue)}: ${download.import_last_error ?? ""}`}
                          </span>
                          {(download.import_retry_count ?? 0) > 0 && (
                            <>
                              <span>•</span>
                              <span>{t("Attempt #%{count}", { count: download.import_retry_count ?? 0 })}</span>
                            </>
                          )}
                          {download.import_next_retry_at && (
                            <>
                              <span>•</span>
                              <span>
                                {t("Next retry: %{time}", {
                                  time: formatNextRetry(t, download.import_next_retry_at),
                                })}
                              </span>
                            </>
                          )}
                        </div>
                      )}

                      {download.removal_error && (
                        <div className="mt-0.5 flex items-center gap-1.5 text-xs text-error" id={`removal-error-${download.id}`}>
                          <Icon name="exclamation-triangle" className="h-3 w-3 shrink-0" />
                          <span className="truncate">
                            {t("Couldn't remove from %{client}: %{error}", {
                              client: download.download_client ?? "",
                              error: download.removal_error,
                            })}
                          </span>
                        </div>
                      )}

                      {softStalled(download) && !removing && (
                        <div className="mt-0.5 flex items-center gap-1.5 text-xs text-warning">
                          <Icon name="clock" className="h-3 w-3 shrink-0" />
                          <span>{t("Download stalled")}</span>
                        </div>
                      )}

                      <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-base-content/60">
                        <span className="inline-flex items-center gap-1" title={t("Size")}>
                          <Icon name="circle-stack" className="h-3 w-3 opacity-70" />
                          {formatFileSize(download.size)}
                        </span>
                        {isQueue && (
                          <>
                            <span className="inline-flex items-center gap-1" title={t("Download speed")}>
                              <Icon name="arrow-down-tray" className="h-3 w-3 opacity-70" />
                              {formatSpeed(download.download_speed)}
                            </span>
                            <span className="inline-flex items-center gap-1" title={t("Upload speed")}>
                              <Icon name="arrow-up-circle" className="h-3 w-3 opacity-70" />
                              {formatSpeed(download.upload_speed)}
                            </span>
                            <span className="inline-flex items-center gap-1" title={t("Time remaining")}>
                              <Icon name="clock" className="h-3 w-3 opacity-70" />
                              {formatEta(t, download.eta)}
                            </span>
                          </>
                        )}
                        {!isQueue && (
                          <>
                            <span className="inline-flex items-center gap-1" title={t("Share ratio")}>
                              <Icon name="scale" className="h-3 w-3 opacity-70" />
                              {formatRatio(download.ratio)}
                            </span>
                            {download.imported_at && (
                              <span className="inline-flex items-center gap-1 text-success/80">
                                <Icon name="check-circle" className="h-3 w-3" />
                                {t.pt("download", "Imported")} {formatDateTime(download.imported_at)}
                              </span>
                            )}
                          </>
                        )}
                        {(download.seeders ?? 0) > 0 && (
                          <span className="inline-flex items-center gap-1" title={t("Seeders")}>
                            {t("Seeders")}: {download.seeders}
                          </span>
                        )}
                      </div>

                      {isQueue && (
                        <div className="mt-1.5 flex items-center gap-2">
                          {["queued", "checking"].includes(download.status) ? (
                            <>
                              <progress className="progress h-1.5 flex-1" />
                              <span className="w-16 shrink-0 text-right text-xs text-base-content/60">
                                {badge.label}
                              </span>
                            </>
                          ) : (
                            <>
                              <progress
                                className={`progress h-1.5 flex-1 ${softStalled(download) ? "progress-warning" : "progress-primary"}`}
                                value={progressValue(download.progress)}
                                max={100}
                              />
                              <span className="w-12 shrink-0 text-right text-xs tabular-nums text-base-content/70">
                                {formatProgress(download.progress)}%
                              </span>
                            </>
                          )}
                        </div>
                      )}
                      {download.client_failure_category && (
                        <div className="mt-1 text-xs text-error">
                          {t("Failure reason")}: {failureReasonLabel(t, download.client_failure_category)}
                          {download.client_error_detail ? ` — ${download.client_error_detail}` : ""}
                        </div>
                      )}
                    </div>
                    {actionsFor(download, "row")}
                  </li>
                );
              })}
            </ul>
          )}
        </div>
      </div>

      {detailDownload && (
        <Modal
          id="download-detail"
          title={t("Download Details")}
          subtitle={detailDownload.title}
          onClose={() => setDetailId(null)}
        >
          <DownloadDetail
            t={t}
            download={detailDownload}
            actions={actionsFor(detailDownload, "drawer")}
            onClose={() => setDetailId(null)}
          />
        </Modal>
      )}

      {removeConfirm && (
        <Modal
          id="remove-confirm-modal"
          title={removeConfirm.kind === "cancel" ? t("Cancel download") : t("Remove from client")}
          onClose={() => setRemoveConfirm(null)}
        >
          <p className="break-words text-base-content/80">
            {removeConfirm.kind === "cancel"
              ? t("Cancel %{title} and remove it from the download client?", {
                  title: removeConfirm.download.title,
                })
              : t("Remove %{title} from the download client and clear it from Mydia?", {
                  title: removeConfirm.download.title,
                })}
          </p>
          <label className="label mt-4 cursor-pointer justify-start gap-3">
            <input
              id="remove-confirm-delete-files"
              type="checkbox"
              className="checkbox checkbox-error"
              checked={removeConfirm.deleteFiles}
              onChange={(e) =>
                setRemoveConfirm({ ...removeConfirm, deleteFiles: e.target.checked })
              }
            />
            <span className="label-text whitespace-normal">
              {removeConfirm.kind === "cancel"
                ? t("Also delete the partly downloaded files from the download folder")
                : t("Also delete the downloaded files from the download folder")}
            </span>
          </label>
          <p className="mt-2 text-sm text-base-content/60">
            {removeConfirm.deleteFiles
              ? t("Files already imported into your library are kept. This cannot be undone.")
              : removeConfirm.kind === "cancel"
                ? t(
                    "The partial files stay in the download folder until you remove them. Grabbing this release again can fail while they are there.",
                  )
                : t("The files stay in the download folder until you remove them.")}
          </p>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" id="remove-confirm-cancel" onClick={() => setRemoveConfirm(null)}>
              {removeConfirm.kind === "cancel" ? t("Keep downloading") : t("Cancel")}
            </button>
            <button
              type="button"
              id="remove-confirm-submit"
              className={`btn ${removeConfirm.deleteFiles ? "btn-error" : "btn-primary"}`}
              disabled={remove.isPending}
              onClick={() =>
                remove.mutate({
                  id: removeConfirm.download.id,
                  kind: removeConfirm.kind,
                  deleteFiles: removeConfirm.deleteFiles,
                })
              }
            >
              {removeConfirm.kind === "cancel"
                ? removeConfirm.deleteFiles
                  ? t("Cancel and delete files")
                  : t("Cancel download")
                : removeConfirm.deleteFiles
                  ? t("Remove and delete files")
                  : t("Remove")}
            </button>
          </div>
        </Modal>
      )}

      {rejectTarget && (
        <Modal id="reject-release-modal" title={t("Reject release")} onClose={() => setRejectTarget(null)}>
          <p className="text-base-content/80">
            {rejectTarget.indexer
              ? t(
                  "Blacklist this release, remove the download and its data from the download client, and search again. Files already imported to the library are kept.",
                )
              : t("Remove this download and search again (no indexer to blacklist)")}
          </p>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setRejectTarget(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-warning"
              id="reject-release-submit"
              disabled={reject.isPending}
              onClick={() => reject.mutate(rejectTarget.id)}
            >
              {t("Reject release")}
            </button>
          </div>
        </Modal>
      )}

      {dismissTarget && (
        <Modal id="dismiss-download-modal" title={t("Dismiss")} onClose={() => setDismissTarget(null)}>
          <p className="text-base-content/80">{t("Are you sure you want to remove this download from history?")}</p>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setDismissTarget(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              id="dismiss-download-submit"
              disabled={dismiss.isPending}
              onClick={() => dismiss.mutate(dismissTarget.id)}
            >
              {t("Dismiss")}
            </button>
          </div>
        </Modal>
      )}

      {clearOpen && (
        <Modal id="clear-completed-modal" title={t("Clear completed downloads")} onClose={() => setClearOpen(false)}>
          <p className="text-base-content/80">
            {t.nt(
              "This clears %{count} completed download from the queue and removes it from the download client.",
              "This clears %{count} completed downloads from the queue and removes them from the download client.",
              clearableCount,
              { count: clearableCount },
            )}
          </p>
          <label className="label mt-4 cursor-pointer justify-start gap-3">
            <input
              id="clear-completed-delete-files"
              type="checkbox"
              className="checkbox checkbox-error"
              checked={clearDeleteFiles}
              onChange={(e) => setClearDeleteFiles(e.target.checked)}
            />
            <span className="label-text">{t("Also permanently delete the downloaded files from disk")}</span>
          </label>
          {clearDeleteFiles && (
            <p className="mt-2 flex items-center gap-1 text-sm text-error">
              <Icon name="exclamation-triangle" className="h-4 w-4" />
              {t.nt(
                "This permanently deletes files for %{count} download from disk. This cannot be undone.",
                "This permanently deletes files for %{count} downloads from disk. This cannot be undone.",
                clearableCount,
                { count: clearableCount },
              )}
            </p>
          )}
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setClearOpen(false)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              id="clear-completed-submit"
              className={`btn ${clearDeleteFiles ? "btn-error" : "btn-primary"}`}
              disabled={clear.isPending}
              onClick={() => clear.mutate(clearDeleteFiles)}
            >
              {clearDeleteFiles ? t("Clear and Delete Files") : t("Clear Completed")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}

function DownloadDetail({
  t,
  download,
  actions,
  onClose,
}: {
  t: Translate;
  download: DownloadView;
  actions: ReactNode;
  onClose: () => void;
}) {
  const badge = displayStatus(t, download);
  const issue = importIssue(download);
  const quality = showValue(metadataValue(download.metadata, "quality"));
  const protocol = showValue(metadataValue(download.metadata, "download_protocol"));
  const events = [
    ["grabbed", t("Grabbed"), download.inserted_at],
    ["last-progress", t("Last progress"), download.last_progress_at],
    ["stalled", t("Stalled since"), download.stalled_since],
    ["completed", t.pt("download", "Completed"), download.completed_at ?? download.db_completed_at],
    ["imported", t.pt("download", "Imported"), download.imported_at],
  ].filter((entry): entry is [string, string, string] => typeof entry[2] === "string" && entry[2] !== "");

  return (
    <div id="download-detail-body" className="space-y-4">
      <div className="flex flex-wrap items-center gap-2">
        <span className={`badge badge-sm ${badge.badgeClass}`}>{badge.label}</span>
        {download.indexer && <span className="badge badge-ghost badge-sm">{download.indexer}</span>}
        {download.download_client && <span className="badge badge-ghost badge-sm">{download.download_client}</span>}
        {download.match_status && (
          <span className="badge badge-outline badge-sm">{download.match_status}</span>
        )}
      </div>

      {download.status === "downloading" && (
        <div className="flex items-center gap-2">
          <progress className="progress progress-primary h-2 flex-1" value={progressValue(download.progress)} max={100} />
          <span className="text-xs tabular-nums">{formatProgress(download.progress)}%</span>
        </div>
      )}

      {softStalled(download) && (
        <div role="alert" className="alert alert-warning alert-soft text-sm">
          <span>{t("Download stalled")}</span>
        </div>
      )}

      {issue != null && (
        <div role="alert" className="alert alert-error alert-soft items-start" id="download-detail-import-error">
          <Icon name="exclamation-triangle" className="mt-0.5 h-4 w-4 shrink-0" />
          <div className="min-w-0">
            <p className="text-sm font-medium">{importIssueLabel(t, issue)}</p>
            {download.import_last_error && (
              <pre className="mt-1 whitespace-pre-wrap break-words text-xs">{download.import_last_error}</pre>
            )}
          </div>
        </div>
      )}

      {download.import_failed_at != null && download.import_failure_reason === "path_mapping_mismatch" && (
        <div role="note" className="alert alert-warning alert-soft items-start text-sm" id="drawer-path-mapping">
          <Icon name="folder" className="mt-0.5 h-4 w-4 shrink-0" />
          <div className="min-w-0">
            <p>
              {t(
                "Mydia can't see the download client's path. This usually means its volume isn't mounted into the Mydia container at the same path.",
              )}
            </p>
            {download.path_mapping_suggestion && (
              <p className="mt-2 break-all font-mono text-xs">
                {download.path_mapping_suggestion.remote_prefix} → {download.path_mapping_suggestion.local_prefix}
              </p>
            )}
            <Link to="/admin/path-mappings" className="link link-warning mt-2 inline-block">
              {t("Add a path mapping")}
            </Link>
          </div>
        </div>
      )}

      {download.removal_error && (
        <div role="alert" className="alert alert-error alert-soft items-start" id="download-detail-removal-error">
          <Icon name="exclamation-triangle" className="mt-0.5 h-4 w-4 shrink-0" />
          <pre className="whitespace-pre-wrap break-words text-xs">
            {t("Couldn't remove from %{client}: %{error}", {
              client: download.download_client ?? "",
              error: download.removal_error,
            })}
          </pre>
        </div>
      )}

      <fieldset id="download-detail-release" className="fieldset">
        <legend className="fieldset-legend">{t.pt("release", "Release")}</legend>
        <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm">
          <DetailRow label={t("Title")} value={download.title} />
          <DetailRow label={t("Quality")} value={quality} />
          <DetailRow label={t("Protocol")} value={protocol} />
          <DetailRow label={t("Size")} value={formatFileSize(download.size)} />
          <DetailRow label={t("Seeders")} value={showValue(download.seeders)} />
          <DetailRow label={t("Leechers")} value={showValue(download.leechers)} />
          <DetailRow label={t("Status")} value={statusLabel(t, download.status)} />
          <DetailRow label={t("Match status")} value={download.match_status} />
          {download.client_failure_category && (
            <DetailRow label={t("Failure reason")} value={failureReasonLabel(t, download.client_failure_category)} />
          )}
          <DetailRow label={t("Error")} value={download.error_message} />
          <DetailRow label={t("Client error detail")} value={download.client_error_detail} />
        </dl>
      </fieldset>

      {download.download_client && (
        <fieldset id="download-detail-client" className="fieldset">
          <legend className="fieldset-legend">{t("Client")}</legend>
          <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm">
            <DetailRow label={t("Name")} value={download.download_client} />
            <DetailRow label={t("Client ID")} value={download.download_client_id} mono />
            <DetailRow label={t("Save path")} value={download.save_path} mono />
            <DetailRow label={t("Downloaded")} value={formatFileSize(download.downloaded)} />
            <DetailRow label={t("Uploaded")} value={formatFileSize(download.uploaded)} />
            <DetailRow label={t("Share ratio")} value={formatRatio(download.ratio)} />
            <DetailRow label={t("Download speed")} value={formatSpeed(download.download_speed)} />
            <DetailRow label={t("Upload speed")} value={formatSpeed(download.upload_speed)} />
          </dl>
        </fieldset>
      )}

      {download.files && download.files.length > 0 && (
        <fieldset id="download-detail-files" className="fieldset">
          <legend className="fieldset-legend">{t("Files")}</legend>
          <ul className="space-y-1 font-mono text-xs">
            {download.files.map((file) => (
              <li key={file} className="break-all">
                {file}
              </li>
            ))}
          </ul>
        </fieldset>
      )}

      <fieldset id="download-detail-timeline" className="fieldset">
        <legend className="fieldset-legend">{t("Timeline")}</legend>
        <ul className="timeline timeline-vertical timeline-compact">
          {events.map(([slug, label, at]) => (
            <li key={slug} id={`download-detail-event-${slug}`}>
              <div className="timeline-middle">
                <Icon name="check-circle" className="h-4 w-4" />
              </div>
              <div className="timeline-end timeline-box text-sm">
                <span className="font-medium">{label}</span>
                <span className="ml-1 text-base-content/60">{formatDateTime(at)}</span>
              </div>
            </li>
          ))}
        </ul>
      </fieldset>

      {(download.import_reported_path ||
        (download.import_retry_count ?? 0) > 0 ||
        download.import_next_retry_at ||
        download.import_failure_reason) && (
        <fieldset id="download-detail-import" className="fieldset">
          <legend className="fieldset-legend">{t.pt("import", "Import")}</legend>
          <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm">
            <DetailRow label={t("Reported path")} value={download.import_reported_path} mono />
            <DetailRow label={t("Failure")} value={download.import_failure_reason} />
            <DetailRow
              label={t("Attempts")}
              value={download.import_retry_count ? String(download.import_retry_count) : null}
            />
            <DetailRow
              label={t("Next retry")}
              value={download.import_next_retry_at ? formatNextRetry(t, download.import_next_retry_at) : null}
            />
          </dl>
        </fieldset>
      )}

      <div className="modal-action mt-auto flex-wrap">
        <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
          {t("Close")}
        </button>
        {actions}
      </div>
    </div>
  );
}

function DetailRow({ label, value, mono = false }: { label: string; value: string | null | undefined; mono?: boolean }) {
  if (value === null || value === undefined || value === "" || value === "false") return null;
  return (
    <>
      <dt className="text-base-content/60">{label}</dt>
      <dd className={`break-all ${mono ? "font-mono text-xs" : ""}`}>{value}</dd>
    </>
  );
}
