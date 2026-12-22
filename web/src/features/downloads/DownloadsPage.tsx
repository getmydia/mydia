import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link, useRouter, useSearch } from "@tanstack/react-router";
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { canEditMedia, useMe } from "../../app/auth";
import { formatDisplay, useTimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  adoptExternalTorrent,
  applyPathMapping,
  builtInDiskQuery,
  clearCompleted,
  clearRemovedClient,
  clientsQuery,
  type DownloadView,
  dismissDownload,
  downloadsKeys,
  downloadsListQuery,
  type ExternalTorrent,
  externalTorrentsQuery,
  keepWaiting,
  listMatchFiles,
  type MatchFiles,
  pauseDownload,
  type RetryKind,
  rejectDownload,
  removeDownload,
  removeExternalTorrent,
  rescanExternalTorrents,
  resumeDownload,
  retryDownload,
  retryRemoval,
  StatusFailure,
} from "./api";
import { LowDiskAlert } from "./BuiltInPanel";
import { ExternalTab } from "./ExternalTab";
import { FilesPanel } from "./FilesPanel";
import type { Translate } from "./format";
import {
  displayStatus,
  displayTitle,
  failureReasonLabel,
  formatDuration,
  formatFileSize,
  formatNextRetry,
  formatProgress,
  formatRatio,
  formatSpeed,
  importIssue,
  importIssueLabel,
  isRemoving,
  progressValue,
  rowState,
  softStalled,
  stallElapsedSeconds,
  statusLabel,
  summaryOf,
} from "./format";
import { HeroIcon } from "./heroIcons";
import {
  buildIssues,
  issueCounts,
  issueKindLabel,
  matchesQuery,
  rematchEligible,
  removedClientGroups,
} from "./issues";
import { MatchFilesModal } from "./MatchFilesModal";
import {
  ActiveFilters,
  ClientShortcut,
  DownloadActions,
  DownloadRow,
  EmptyState,
  FilterBar,
  IssueRow,
  MoreMenu,
  RemovedClientAlert,
  StatsBar,
  TabBar,
} from "./QueueParts";
import { parseQueueSearch, type QueueSearch, queuePath } from "./queueSearch";
import { type MatchMode, RematchDialog } from "./RematchDialog";
import { SegmentedControl } from "./Segmented";
import { removalWarning } from "./seedingGoal";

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
      return copy.sort(
        (a, b) => (a.eta ?? Number.MAX_SAFE_INTEGER) - (b.eta ?? Number.MAX_SAFE_INTEGER),
      );
    case "imported_desc":
      return copy.sort((a, b) =>
        compare(b.imported_at ?? b.inserted_at, a.imported_at ?? a.inserted_at),
      );
    case "imported_asc":
      return copy.sort((a, b) =>
        compare(a.imported_at ?? a.inserted_at, b.imported_at ?? b.inserted_at),
      );
    default:
      return copy.sort((a, b) => compare(b.inserted_at, a.inserted_at));
  }
}

function metadataValue(metadata: unknown, key: string): unknown {
  return metadata && typeof metadata === "object"
    ? (metadata as Record<string, unknown>)[key]
    : undefined;
}

function showValue(value: unknown): string | null {
  if (value === null || value === undefined || value === false || value === "") {
    return null;
  }
  if (typeof value === "string" || typeof value === "number") {
    return String(value);
  }
  return JSON.stringify(value);
}

function failureMessage(e: unknown, fallback: string): string {
  return e instanceof ApiFailure && e.message ? e.message : fallback;
}

export function DownloadsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const router = useRouter();
  const rawSearch = useSearch({ strict: false }) as Record<string, unknown>;
  const state = useMemo(() => parseQueueSearch(rawSearch), [rawSearch]);
  const { view } = state;
  const me = useMe();
  const canEdit = canEditMedia(me.data?.role);
  const display = useTimeDisplay();
  const [sortBy, setSortBy] = useState("added_desc");
  const [selectionMode, setSelectionMode] = useState(false);
  const [selectedIds, setSelectedIds] = useState<ReadonlySet<string>>(new Set());
  // Read the live location, not this render's `state`: the search box applies its change after a debounce.
  const go = (changes: Partial<QueueSearch>) =>
    void router.navigate({
      href: queuePath(
        parseQueueSearch(router.state.location.search as Record<string, unknown>),
        changes,
      ),
    });
  const detailId = state.download;
  const setDetailId = (id: string | null) => go({ download: id });
  const [removeConfirm, setRemoveConfirm] = useState<
    | { download: DownloadView; kind: "cancel" | "clear"; deleteFiles: boolean }
    | { torrent: ExternalTorrent; kind: "clear"; deleteFiles: boolean }
    | null
  >(null);
  const removeTitle =
    removeConfirm &&
    ("torrent" in removeConfirm ? removeConfirm.torrent.title : removeConfirm.download.title);
  const removalRisk =
    removeConfirm && "download" in removeConfirm
      ? removalWarning(t, removeConfirm.download.seeding_goal)
      : null;
  const [rejectTarget, setRejectTarget] = useState<DownloadView | null>(null);
  const [dismissTarget, setDismissTarget] = useState<DownloadView | null>(null);
  const [clearOpen, setClearOpen] = useState(false);
  const [clearDeleteFiles, setClearDeleteFiles] = useState(false);
  const [rematchTarget, setRematchTarget] = useState<{
    download: DownloadView;
    mode: MatchMode;
  } | null>(null);
  const [matchFiles, setMatchFiles] = useState<{
    download: DownloadView;
    listing: MatchFiles;
  } | null>(null);
  const [searchOpenFor, setSearchOpenFor] = useState<string | null>(null);
  const [flash, setFlash] = useState<Flash | null>(null);

  useEffect(() => {
    document.title = `${t("Downloads")} · Mydia`;
  }, [t]);

  const query = useQuery(downloadsListQuery("all"));
  const lowDisk = useQuery(builtInDiskQuery());
  const scan = useQuery(externalTorrentsQuery());
  const allRows = query.data ?? [];
  const refresh = () => queryClient.invalidateQueries({ queryKey: downloadsKeys.lists() });

  const dirtyFlash = (kind: Flash["kind"], text: string) => setFlash({ kind, text });

  const actionError = (e: unknown, fallback: string) => {
    const message = e instanceof ApiFailure ? e.message : "";
    if (message === "Download not found") {
      dirtyFlash("error", t("That download no longer exists."));
    } else if (message === "removal_in_progress") {
      dirtyFlash("info", t("The last removal attempt is still finishing. Try again shortly."));
    } else if (message === "already_imported") {
      dirtyFlash("error", t("That download was already imported"));
    } else {
      dirtyFlash("error", fallback);
    }
  };

  const pause = useMutation({
    mutationFn: pauseDownload,
    onSuccess: () => {
      dirtyFlash("info", t("Download paused"));
      void refresh();
    },
    onError: (e) =>
      actionError(
        e,
        t("Failed to pause download: %{reason}", { reason: failureMessage(e, "unknown") }),
      ),
  });

  const resume = useMutation({
    mutationFn: resumeDownload,
    onSuccess: () => {
      dirtyFlash("info", t("Download resumed"));
      void refresh();
    },
    onError: (e) =>
      actionError(
        e,
        t("Failed to resume download: %{reason}", { reason: failureMessage(e, "unknown") }),
      ),
  });

  const remove = useMutation({
    mutationFn: (vars: { id: string; kind: "cancel" | "clear"; deleteFiles: boolean }) =>
      removeDownload(vars.id, vars.kind, vars.deleteFiles),
    onSuccess: (_, vars) => {
      dirtyFlash(
        "info",
        vars.kind === "cancel" ? t("Cancelling the download") : t("Download cleared"),
      );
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
      dirtyFlash(
        "info",
        vars.kind === "import" ? t("Import retry initiated") : t("Download re-initiated"),
      );
      void refresh();
    },
    onError: (e, vars) => {
      if (vars.kind === "import") {
        dirtyFlash("error", t("Failed to retry import"));
      } else if (e instanceof ApiFailure && e.message === "already_imported") {
        dirtyFlash("error", t("That download was already imported"));
      } else {
        dirtyFlash(
          "error",
          t("Failed to retry download: %{reason}", { reason: failureMessage(e, "unknown") }),
        );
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

  const applyMapping = useMutation({
    mutationFn: (suggestion: { remote_prefix: string; local_prefix: string }) =>
      applyPathMapping({
        remote_prefix: suggestion.remote_prefix,
        local_prefix: suggestion.local_prefix,
      }),
    onSuccess: (result) => {
      dirtyFlash(
        "info",
        t.nt(
          "Mapping added. Retrying %{count} affected download.",
          "Mapping added. Retrying %{count} affected downloads.",
          result.retried,
          { count: result.retried },
        ),
      );
      void queryClient.invalidateQueries({ queryKey: downloadsKeys.pathMappings() });
      void queryClient.invalidateQueries({ queryKey: downloadsKeys.pathMappingSuggestions() });
      void refresh();
    },
    onError: (e) => {
      const status = e instanceof StatusFailure ? e.status : null;
      const message = e instanceof ApiFailure ? e.message : "";
      if (status === 403) {
        dirtyFlash("error", t("Admin access required to add a path mapping"));
      } else if (status === 409 || message.includes("remote_prefix has already been taken")) {
        dirtyFlash(
          "error",
          t("A mapping for this path already exists. Edit it on the Path Mappings page."),
        );
      } else if (message) {
        dirtyFlash("error", t("Couldn't add the mapping: %{reason}", { reason: message }));
      } else {
        dirtyFlash("error", t("An error occurred"));
      }
      void refresh();
    },
  });
  /** The "apply suggested mapping" action for a download, when it has a suggestion. */
  const applyMappingAction = (
    suggestion: { remote_prefix: string; local_prefix: string } | null | undefined,
  ) => (suggestion ? () => applyMapping.mutate(suggestion) : undefined);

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
      if (detailId === id) {
        setDetailId(null);
      }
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
      if (detailId === id) {
        setDetailId(null);
      }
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
          : t.nt(
              "Clearing %{count} completed download",
              "Clearing %{count} completed downloads",
              count,
              {
                count,
              },
            ),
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

  const refreshScan = () => queryClient.invalidateQueries({ queryKey: downloadsKeys.external() });
  const torrentVanished = () => {
    dirtyFlash("error", t("That torrent is no longer in the client"));
    void refreshScan();
  };

  const adopt = useMutation({
    mutationFn: (vars: { torrentId: string; mediaItemId: string }) =>
      adoptExternalTorrent(vars.torrentId, vars.mediaItemId),
    onSuccess: () => {
      dirtyFlash("info", t("Download matched and import queued"));
      setSearchOpenFor(null);
      void refresh();
      void refreshScan();
    },
    onError: (e) => {
      if (e instanceof StatusFailure && e.status === 404) {
        torrentVanished();
        return;
      }
      if (e instanceof StatusFailure && e.status === 409) {
        dirtyFlash("info", t("That torrent is already tracked"));
      } else {
        dirtyFlash("error", t("Failed to match download"));
      }
      void refresh();
      void refreshScan();
    },
  });

  const removeTorrent = useMutation({
    mutationFn: (vars: { id: string; deleteFiles: boolean }) =>
      removeExternalTorrent(vars.id, vars.deleteFiles),
    onSuccess: () => {
      setRemoveConfirm(null);
      dirtyFlash("info", t("Removed from the download client"));
      void refreshScan();
    },
    onError: (e) => {
      setRemoveConfirm(null);
      if (e instanceof StatusFailure && e.status === 404) {
        torrentVanished();
      } else {
        dirtyFlash("error", t("Could not remove that torrent from the client"));
        void refreshScan();
      }
    },
  });

  const rescan = useMutation({
    mutationFn: rescanExternalTorrents,
    onSuccess: (data) => {
      queryClient.setQueryData(downloadsKeys.external(), data);
      dirtyFlash("info", t("Rescanned download clients"));
    },
    onError: (e) => dirtyFlash("error", failureMessage(e, t("An error occurred"))),
  });

  const openMatchFiles = useMutation({
    mutationFn: async (download: DownloadView) => ({
      download,
      listing: await listMatchFiles(download.id),
    }),
    onSuccess: (opened) => {
      setDetailId(null);
      setMatchFiles(opened);
    },
    onError: (e) =>
      e instanceof StatusFailure && e.status === 409
        ? dirtyFlash(
            "error",
            t("Mydia could not read this download's folder and has no recorded listing for it."),
          )
        : actionError(e, failureMessage(e, t("An error occurred"))),
  });

  const wait = useMutation({
    mutationFn: keepWaiting,
    onSuccess: () => {
      dirtyFlash("info", t("Stall timer reset. Mydia will keep waiting on this download."));
      void refresh();
    },
    onError: (e) => {
      actionError(e, t("Could not reset the stall timer"));
      void refresh();
    },
  });

  const clients = useQuery(clientsQuery());
  const clientUrls = useMemo(() => {
    const urls: Record<string, string> = {};
    for (const client of clients.data ?? []) {
      if (client.web_ui_url) {
        urls[client.name] = client.web_ui_url;
      }
    }
    return urls;
  }, [clients.data]);

  const activeRows = useMemo(() => allRows.filter(isActiveRow), [allRows]);
  const needsMatching = scan.data?.needs_matching;
  const issues = useMemo(
    () => buildIssues(t, needsMatching ?? [], allRows),
    [t, needsMatching, allRows],
  );
  const counts = useMemo(() => issueCounts(issues), [issues]);
  const removedGroups = useMemo(() => removedClientGroups(allRows), [allRows]);
  const viewRows = useMemo(() => {
    if (view === "active") {
      return activeRows;
    }
    if (view === "imported") {
      return allRows.filter((row) => row.imported_at != null);
    }
    return [...activeRows, ...allRows.filter((row) => row.imported_at != null)];
  }, [allRows, activeRows, view]);

  const clientOptions = useMemo(() => {
    const names = new Set<string>();
    for (const row of allRows) {
      if (row.download_client) {
        names.add(row.download_client);
      }
    }
    return [...names].sort();
  }, [allRows]);

  const filteredRows = useMemo(() => {
    const filtered = viewRows.filter((row) => {
      if (!matchesQuery([displayTitle(row), row.title], state.q)) {
        return false;
      }
      if (state.client && row.download_client !== state.client) {
        return false;
      }
      if (state.status && rowState(row) !== state.status) {
        return false;
      }
      return true;
    });
    return sortRows(filtered, sortBy);
  }, [viewRows, state.q, state.client, state.status, sortBy]);

  const filteredIssues = useMemo(
    () =>
      issues.filter(
        (issue) =>
          (state.kind == null || issue.kind === state.kind) &&
          (state.client == null || issue.client === state.client) &&
          matchesQuery([issue.title, issue.subtitle], state.q),
      ),
    [issues, state.kind, state.client, state.q],
  );

  const external = scan.data?.external;
  const filteredExternal = useMemo(
    () =>
      (external ?? []).filter(
        (torrent) =>
          (state.client == null || torrent.client === state.client) &&
          matchesQuery([torrent.title], state.q),
      ),
    [external, state.client, state.q],
  );

  const summary = useMemo(() => summaryOf(activeRows), [activeRows]);
  const clearableCount = useMemo(
    () =>
      allRows.filter((row) => row.imported_at != null && row.removal_requested_at == null).length,
    [allRows],
  );
  const detailDownload = detailId ? (allRows.find((row) => row.id === detailId) ?? null) : null;
  const filtersActive = Boolean(state.q || state.client || state.status || state.kind);

  const clearRemoved = useMutation({
    mutationFn: clearRemovedClient,
    onSuccess: (cleared, client) => {
      dirtyFlash(
        "info",
        t.nt(
          "Cleared %{count} download referencing '%{client}'",
          "Cleared %{count} downloads referencing '%{client}'",
          cleared,
          { count: cleared, client },
        ),
      );
      void refresh();
    },
    onError: (e) => dirtyFlash("error", failureMessage(e, t("An error occurred"))),
  });

  const clearFilters = () => go({ q: null, client: null, status: null, kind: null });

  const filterChips: { key: string; label: string }[] = [];
  if (state.q) {
    filterChips.push({ key: "q", label: `"${state.q}"` });
  }
  if (state.client) {
    filterChips.push({ key: "client", label: t("Client: %{client}", { client: state.client }) });
  }
  if (state.status) {
    filterChips.push({
      key: "status",
      label: t("Status: %{status}", { status: statusLabel(t, state.status) }),
    });
  }
  if (state.kind) {
    filterChips.push({
      key: "kind",
      label: t("Kind: %{kind}", { kind: issueKindLabel(t, state.kind) }),
    });
  }

  const emptyState = (() => {
    if (state.tab === "external") {
      return {
        icon: "inbox-stack",
        title: t("Nothing unmanaged"),
        description: t("Torrents in your clients that Mydia does not manage will appear here"),
        clear: false,
      };
    }
    if (filtersActive) {
      return {
        icon: "funnel",
        title: t("No downloads match"),
        description: t("Try a different search or clear the filters."),
        clear: true,
      };
    }
    if (state.tab === "issues") {
      return {
        icon: "check-circle",
        title: t("No issues"),
        description: t("All downloads completed successfully"),
        clear: false,
      };
    }
    if (view === "imported") {
      return {
        icon: "check-circle",
        title: t("No imported downloads"),
        description: t("Imported downloads that are still seeding will appear here"),
        clear: false,
      };
    }
    if (view === "all") {
      return {
        icon: "arrow-down-tray",
        title: t("No downloads"),
        description: t("Nothing is downloading and nothing imported is still in your clients"),
        clear: false,
      };
    }
    return {
      icon: "arrow-down-tray",
      title: t("Queue is empty"),
      description: t("No downloads currently in progress"),
      clear: false,
    };
  })();

  const downloadsEmpty = filteredRows.length === 0;
  const listEmpty =
    state.tab === "issues"
      ? filteredIssues.length === 0 && (filtersActive || removedGroups.length === 0)
      : state.tab === "external"
        ? filteredExternal.length === 0
        : downloadsEmpty;
  const selectable =
    state.tab === "downloads"
      ? filteredRows.map((row) => row.id)
      : state.tab === "issues"
        ? filteredIssues.filter((issue) => issue.kind !== "needs_matching").map((issue) => issue.id)
        : [];

  const toggleSelectAll = () => {
    if (selectionMode && selectedIds.size > 0) {
      setSelectedIds(new Set());
      setSelectionMode(false);
    } else {
      setSelectedIds(new Set(selectable));
      setSelectionMode(true);
    }
  };
  const toggleSelect = (id: string) => {
    const next = new Set(selectedIds);
    if (!next.delete(id)) {
      next.add(id);
    }
    setSelectedIds(next);
    setSelectionMode(true);
  };
  const finishBatch = (message: string) => {
    dirtyFlash("info", message);
    setSelectedIds(new Set());
    setSelectionMode(false);
    void refresh();
  };
  const batch = async (
    run: (row: DownloadView) => Promise<unknown>,
    done: (count: number) => string,
  ) => {
    const rows = allRows.filter((row) => selectedIds.has(row.id));
    const results = await Promise.allSettled(rows.map(run));
    finishBatch(done(results.filter((result) => result.status === "fulfilled").length));
  };
  const batchRetry = () =>
    batch(
      (row) =>
        importIssue(row) != null || row.import_failed_at != null
          ? retryDownload(row.id, "import")
          : retryDownload(row.id, "regrab"),
      (count) => t.nt("Retried %{count} issue", "Retried %{count} issues", count, { count }),
    );
  const batchDismiss = () => {
    if (!window.confirm(t("Dismiss selected issues?"))) {
      return;
    }
    void batch(
      (row) => dismissDownload(row.id),
      (count) => t.nt("Dismissed %{count} issue", "Dismissed %{count} issues", count, { count }),
    );
  };
  const batchDelete = () => {
    if (!window.confirm(t("Delete selected downloads?"))) {
      return;
    }
    void batch(
      (row) => removeDownload(row.id, "clear", true),
      (count) =>
        t.nt("Removing %{count} download", "Removing %{count} downloads", count, { count }),
    );
  };

  const dismissIssue = (id: string) => {
    if (window.confirm(t("Dismiss this issue?"))) {
      dismiss.mutate(id);
    }
  };

  const openRematch = (download: DownloadView, mode: MatchMode) => {
    setDetailId(null);
    setRematchTarget({ download, mode });
  };
  const toggleSearch = (id: string) => setSearchOpenFor((open) => (open === id ? null : id));

  const actionsFor = (download: DownloadView, context: "row" | "drawer") => {
    if (isRemoving(download)) {
      return null;
    }
    const issue = importIssue(download);
    const queue = download.imported_at == null;
    const failed = ["failed", "missing"].includes(download.status) || issue != null;
    const stalled = softStalled(download);
    return (
      <div
        className="flex flex-wrap items-center justify-end gap-1"
        id={`${context}-actions-${download.id}`}
      >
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
              onClick={() => setRemoveConfirm({ download, kind: "cancel", deleteFiles: true })}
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
        {queue && canEdit && (
          <button
            type="button"
            className="btn btn-ghost btn-xs"
            id={`${context}-change-match-${download.id}`}
            onClick={() => openRematch(download, "inflight")}
          >
            {t("Change match")}
          </button>
        )}
        {!queue && canEdit && rematchEligible(download) && (
          <button
            type="button"
            className="btn btn-ghost btn-xs"
            id={`${context}-rematch-${download.id}`}
            title={t("Re-match to the correct title")}
            onClick={() => openRematch(download, "postimport")}
          >
            {t("Change match")}
          </button>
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
  const selectButton =
    (state.tab === "downloads" && !downloadsEmpty) ||
    (state.tab === "issues" && selectable.length > 0) ? (
      <button
        id="downloads-select"
        type="button"
        className="btn btn-sm btn-primary"
        onClick={toggleSelectAll}
      >
        {selectionMode && selectedIds.size > 0 ? (
          <>
            <HeroIcon name="x-mark" className="w-4 h-4" />
            <span className="hidden sm:inline ml-1">{t("Cancel")}</span>
          </>
        ) : selectionMode ? (
          <>
            <HeroIcon name="check" className="w-4 h-4" />
            <span className="hidden sm:inline ml-1">{t.pt("selection", "Select All")}</span>
          </>
        ) : (
          <>
            <HeroIcon name="check-circle" className="w-4 h-4" />
            <span className="hidden sm:inline ml-1">{t.pt("selection", "Select")}</span>
          </>
        )}
      </button>
    ) : null;

  const tabs = [
    {
      key: "downloads" as const,
      label: t("Downloads"),
      icon: "arrow-down-tray",
      count: activeRows.length,
      dot: summary.stalled > 0,
    },
    {
      key: "issues" as const,
      label: t("Issues"),
      icon: "exclamation-triangle",
      count: issues.length,
      tone: "error" as const,
    },
    {
      key: "external" as const,
      label: t("External"),
      icon: "inbox-stack",
      count: external?.length ?? 0,
    },
  ];

  return (
    <div className="flex flex-col h-full">
      <LowDiskAlert id="downloads-low-disk" className="mb-4" message={lowDisk.data} />
      <div className="flex flex-col md:flex-row md:items-center md:justify-between gap-4 mb-6">
        <div>
          <h1 className="text-3xl font-bold">{t("Downloads")}</h1>
          <p className="text-base-content/70 mt-1">
            {t("Monitor active downloads and troubleshoot issues")}
          </p>
        </div>
        <div className="flex gap-2">
          <ClientShortcut urls={clientUrls} />
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            id="downloads-refresh"
            disabled={query.isFetching}
            onClick={() => {
              void query.refetch();
              void clients.refetch();
              void scan.refetch();
            }}
          >
            <HeroIcon name="arrow-path" className="w-4 h-4" />
            <span className="hidden sm:inline ml-1">{t("Refresh")}</span>
          </button>
          {selectButton}
          <MoreMenu
            onClearCompleted={() => {
              setClearDeleteFiles(false);
              setClearOpen(true);
            }}
          />
        </div>
      </div>

      <FlashBanner flash={flash} />

      <StatsBar summary={summary} />

      <TabBar state={state} tabs={tabs}>
        <div id="downloads-toolbar" className="flex flex-wrap items-center gap-2 mb-3">
          {state.tab === "downloads" && (
            <SegmentedControl
              id="downloads-view"
              value={view}
              label={t("Which downloads to show")}
              onSelect={(next) => {
                setSortBy("added_desc");
                go({ view: next, status: null, download: null });
              }}
              options={[
                { value: "active", id: "downloads-view-active", label: t.pt("download", "Active") },
                {
                  value: "imported",
                  id: "downloads-view-imported",
                  label: t.pt("download", "Imported"),
                },
                { value: "all", id: "downloads-view-all", label: t("All") },
              ]}
            />
          )}
          <FilterBar
            state={state}
            clients={clientOptions}
            showStatus={state.tab === "downloads" && view === "active"}
            issueCounts={state.tab === "issues" ? counts : null}
            onChange={go}
          />
          {state.tab === "downloads" && !downloadsEmpty && (
            <form
              id="downloads-sort-form"
              className="sm:ml-auto"
              onSubmit={(e) => e.preventDefault()}
            >
              <label className="sr-only" htmlFor="downloads-sort">
                {t("Sort downloads")}
              </label>
              <select
                id="downloads-sort"
                name="sort_by"
                className="select select-sm w-full sm:w-auto"
                title={t("Sort downloads")}
                value={sortBy}
                onChange={(e) => setSortBy(e.target.value)}
              >
                {sortOptions.map(([value, label]) => (
                  <option key={value} value={value}>
                    {t(label)}
                  </option>
                ))}
              </select>
            </form>
          )}
        </div>

        <ActiveFilters
          chips={filterChips}
          onRemove={(key) => go({ [key]: null } as Partial<QueueSearch>)}
          onClear={clearFilters}
        />

        {selectedIds.size > 0 && (
          <div
            id="downloads-batch-bar"
            className="alert alert-soft sticky top-[max(4rem,calc(3.5rem+env(safe-area-inset-top,0px)))] lg:top-0 z-10 mb-4 shadow-lg"
          >
            <div className="flex-1">
              <span className="font-semibold">
                {t.npt(
                  "selection count",
                  "%{count} selected",
                  "%{count} selected",
                  selectedIds.size,
                  {
                    count: selectedIds.size,
                  },
                )}
              </span>
            </div>
            <div className="join">
              {state.tab === "issues" ? (
                <>
                  <button
                    id="downloads-batch-retry"
                    type="button"
                    className="btn btn-sm btn-primary join-item"
                    onClick={() => void batchRetry()}
                  >
                    <HeroIcon name="arrow-path" className="w-4 h-4" /> {t("Retry")}
                  </button>
                  <button
                    id="downloads-batch-dismiss"
                    type="button"
                    className="btn btn-sm join-item"
                    onClick={batchDismiss}
                  >
                    <HeroIcon name="x-mark" className="w-4 h-4" /> {t("Dismiss")}
                  </button>
                </>
              ) : (
                <button
                  id="downloads-batch-delete"
                  type="button"
                  className="btn btn-sm btn-error join-item"
                  onClick={batchDelete}
                >
                  <HeroIcon name="trash" className="w-4 h-4" /> {t("Delete")}
                </button>
              )}
              <button type="button" className="btn btn-sm join-item" onClick={toggleSelectAll}>
                {t.pt("selection", "Clear")}
              </button>
            </div>
          </div>
        )}

        {query.isLoading && (
          <p className="py-8 text-center text-base-content/60">{t("Loading downloads…")}</p>
        )}

        {query.isError && (
          <div role="alert" className="alert alert-error mb-4">
            <span>{t("Failed to load downloads")}</span>
            <button type="button" className="btn btn-sm" onClick={() => void query.refetch()}>
              {t("Retry")}
            </button>
          </div>
        )}

        {!query.isLoading && !query.isError && listEmpty && (
          <EmptyState
            icon={emptyState.icon}
            title={emptyState.title}
            description={emptyState.description}
            action={
              emptyState.clear ? (
                <button
                  type="button"
                  id="downloads-empty-clear-filters"
                  className="btn btn-sm btn-primary"
                  onClick={clearFilters}
                >
                  {t.pt("filters", "Clear filters")}
                </button>
              ) : undefined
            }
          />
        )}

        {!query.isLoading && !query.isError && state.tab === "downloads" && !downloadsEmpty && (
          <ul id="downloads-list" className="list">
            {filteredRows.map((download) => (
              <DownloadRow
                key={download.id}
                download={download}
                clientUrl={
                  download.download_client ? clientUrls[download.download_client] : undefined
                }
                display={display}
                selectionMode={selectionMode}
                selected={selectedIds.has(download.id)}
                onToggleSelect={() => toggleSelect(download.id)}
                onOpen={() => setDetailId(download.id)}
                onRejectStalled={() => setRejectTarget(download)}
                onKeepWaiting={() => wait.mutate(download.id)}
                actions={
                  <DownloadActions
                    download={download}
                    onDetails={() => setDetailId(download.id)}
                    onPause={() => pause.mutate(download.id)}
                    onResume={() => resume.mutate(download.id)}
                    onCancel={() =>
                      setRemoveConfirm({ download, kind: "cancel", deleteFiles: true })
                    }
                    onClear={() => setRemoveConfirm({ download, kind: "clear", deleteFiles: true })}
                    onRematch={
                      canEdit && rematchEligible(download)
                        ? () => openRematch(download, "postimport")
                        : undefined
                    }
                    onChangeMatch={canEdit ? () => openRematch(download, "inflight") : undefined}
                  />
                }
              />
            ))}
          </ul>
        )}

        {!query.isLoading && !query.isError && state.tab === "issues" && (
          <div className="flex flex-col gap-3">
            {removedGroups.map((group) => (
              <RemovedClientAlert
                key={group.client}
                group={group}
                onClear={() => {
                  const message = t.nt(
                    "Clear %{count} download from '%{client}'? This removes the record from Mydia only.",
                    "Clear %{count} downloads from '%{client}'? This removes the records from Mydia only.",
                    group.count,
                    { count: group.count, client: group.client },
                  );
                  if (window.confirm(message)) {
                    clearRemoved.mutate(group.client);
                  }
                }}
              />
            ))}
            <ul id="issues-list" className="list">
              {filteredIssues.map((issue) => (
                <IssueRow
                  key={issue.id}
                  issue={issue}
                  clientUrl={issue.client ? clientUrls[issue.client] : undefined}
                  selectionMode={selectionMode}
                  selected={selectedIds.has(issue.id)}
                  onToggleSelect={() => toggleSelect(issue.id)}
                  onOpen={() => setDetailId(issue.id)}
                  onMatchFiles={() => {
                    if (issue.kind !== "needs_matching") {
                      openMatchFiles.mutate(issue.download);
                    }
                  }}
                  onRetryImport={() => retry.mutate({ id: issue.id, kind: "import" })}
                  onRetryDownload={() => retry.mutate({ id: issue.id, kind: "regrab" })}
                  onRetryRemoval={() => retryRemove.mutate(issue.id)}
                  onApplyMapping={
                    issue.kind === "import_failed"
                      ? applyMappingAction(issue.download.path_mapping_suggestion)
                      : undefined
                  }
                  applyingMapping={applyMapping.isPending}
                  onDismiss={() => dismissIssue(issue.id)}
                  canEdit={canEdit}
                  searchOpen={searchOpenFor === issue.id}
                  matching={adopt.isPending}
                  onToggleSearch={() => toggleSearch(issue.id)}
                  onMatch={(mediaItemId) => adopt.mutate({ torrentId: issue.id, mediaItemId })}
                  onRemoveTorrent={() => {
                    if (issue.kind === "needs_matching") {
                      setRemoveConfirm({
                        torrent: issue.torrent,
                        kind: "clear",
                        deleteFiles: true,
                      });
                    }
                  }}
                />
              ))}
            </ul>
          </div>
        )}

        {!query.isLoading && !query.isError && state.tab === "external" && (
          <ExternalTab
            torrents={filteredExternal}
            failedClients={scan.data?.failed_clients ?? []}
            canEdit={canEdit}
            rescanning={rescan.isPending}
            searchOpenFor={searchOpenFor}
            matching={adopt.isPending}
            onRescan={() => rescan.mutate()}
            onToggleSearch={toggleSearch}
            onMatch={(torrentId, mediaItemId) => adopt.mutate({ torrentId, mediaItemId })}
          />
        )}
      </TabBar>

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
            onApplyMapping={applyMappingAction(detailDownload.path_mapping_suggestion)}
            applyingMapping={applyMapping.isPending}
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
                  title: removeTitle ?? "",
                })
              : t("Remove %{title} from the download client and clear it from Mydia?", {
                  title: removeTitle ?? "",
                })}
          </p>
          {removalRisk && (
            <p id="remove-confirm-warning" className="alert alert-warning alert-soft mt-4 text-sm">
              {removalRisk}
            </p>
          )}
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
            <button
              type="button"
              className="btn btn-ghost"
              id="remove-confirm-cancel"
              onClick={() => setRemoveConfirm(null)}
            >
              {removeConfirm.kind === "cancel" ? t("Keep downloading") : t("Cancel")}
            </button>
            <button
              type="button"
              id="remove-confirm-submit"
              className={`btn ${removeConfirm.deleteFiles ? "btn-error" : "btn-primary"}`}
              disabled={remove.isPending || removeTorrent.isPending}
              onClick={() => {
                const { deleteFiles } = removeConfirm;
                if ("torrent" in removeConfirm) {
                  removeTorrent.mutate({ id: removeConfirm.torrent.id, deleteFiles });
                } else {
                  const { download, kind } = removeConfirm;
                  remove.mutate({ id: download.id, kind, deleteFiles });
                }
              }}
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
        <Modal
          id="reject-release-modal"
          title={t("Reject release")}
          onClose={() => setRejectTarget(null)}
        >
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
        <Modal
          id="dismiss-download-modal"
          title={t("Dismiss")}
          onClose={() => setDismissTarget(null)}
        >
          <p className="text-base-content/80">
            {t("Are you sure you want to remove this download from history?")}
          </p>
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
        <Modal
          id="clear-completed-modal"
          title={t("Clear completed downloads")}
          onClose={() => setClearOpen(false)}
        >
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
            <span className="label-text">
              {t("Also permanently delete the downloaded files from disk")}
            </span>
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

      {matchFiles && (
        <MatchFilesModal
          download={matchFiles.download}
          listing={matchFiles.listing}
          onClose={() => setMatchFiles(null)}
          onQueued={(count) => {
            setMatchFiles(null);
            dirtyFlash(
              "info",
              t.nt("Import queued for %{count} file", "Import queued for %{count} files", count, {
                count,
              }),
            );
            void refresh();
          }}
          onGone={() => {
            setMatchFiles(null);
            dirtyFlash("error", t("That download no longer exists."));
            void refresh();
          }}
          onReject={() => {
            setMatchFiles(null);
            setRejectTarget(matchFiles.download);
          }}
        />
      )}

      {rematchTarget && (
        <RematchDialog
          download={rematchTarget.download}
          mode={rematchTarget.mode}
          onClose={() => setRematchTarget(null)}
          onFlash={(kind, text) => dirtyFlash(kind, text)}
          onRefresh={() => {
            void refresh();
            void queryClient.invalidateQueries({ queryKey: ["library"] });
          }}
        />
      )}
    </div>
  );
}

function DownloadDetail({
  t,
  download,
  actions,
  onApplyMapping,
  applyingMapping,
  onClose,
}: {
  t: Translate;
  download: DownloadView;
  actions: ReactNode;
  onApplyMapping?: () => void;
  applyingMapping?: boolean;
  onClose: () => void;
}) {
  const display = useTimeDisplay();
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
  ].filter(
    (entry): entry is [string, string, string] => typeof entry[2] === "string" && entry[2] !== "",
  );

  return (
    <div id="download-detail-body" className="space-y-4">
      <div className="flex flex-wrap items-center gap-2">
        <span className={`badge badge-sm ${badge.badgeClass}`}>{badge.label}</span>
        {download.indexer && <span className="badge badge-ghost badge-sm">{download.indexer}</span>}
        {download.download_client && (
          <span className="badge badge-ghost badge-sm">{download.download_client}</span>
        )}
        {download.match_status && (
          <span className="badge badge-outline badge-sm">{download.match_status}</span>
        )}
      </div>

      {download.status === "downloading" && (
        <div className="flex items-center gap-2">
          <progress
            className="progress progress-primary h-2 flex-1"
            value={progressValue(download.progress)}
            max={100}
          />
          <span className="text-xs tabular-nums">{formatProgress(download.progress)}%</span>
        </div>
      )}

      {softStalled(download) && (
        <div role="alert" className="alert alert-warning alert-soft text-sm">
          <span>
            {t("No progress for %{duration}.", {
              duration: formatDuration(t, stallElapsedSeconds(download)),
            })}
          </span>
        </div>
      )}

      {issue != null && (
        <div
          role="alert"
          className="alert alert-error alert-soft items-start"
          id="download-detail-import-error"
        >
          <Icon name="exclamation-triangle" className="mt-0.5 h-4 w-4 shrink-0" />
          <div className="min-w-0">
            <p className="text-sm font-medium">{importIssueLabel(t, issue)}</p>
            {download.import_last_error && (
              <pre className="mt-1 whitespace-pre-wrap break-words text-xs">
                {download.import_last_error}
              </pre>
            )}
          </div>
        </div>
      )}

      {download.import_failed_at != null &&
        download.import_failure_reason === "path_mapping_mismatch" && (
          <div
            role="note"
            className="alert alert-warning alert-soft items-start text-sm"
            id="drawer-path-mapping"
          >
            <Icon name="folder" className="mt-0.5 h-4 w-4 shrink-0" />
            <div className="min-w-0">
              <p>
                {t(
                  "Mydia can't see the download client's path. This usually means its volume isn't mounted into the Mydia container at the same path.",
                )}
              </p>
              {download.path_mapping_suggestion ? (
                <>
                  <p className="mt-2 break-all font-mono text-xs">
                    {download.path_mapping_suggestion.remote_prefix} →{" "}
                    {download.path_mapping_suggestion.local_prefix}
                  </p>
                  <div className="mt-2 flex flex-wrap items-center gap-2">
                    <button
                      id={`drawer-apply-mapping-${download.id}`}
                      type="button"
                      className="btn btn-warning btn-xs"
                      disabled={applyingMapping || !onApplyMapping}
                      aria-label={t("Apply mapping %{remote} to %{local} and retry", {
                        remote: download.path_mapping_suggestion.remote_prefix,
                        local: download.path_mapping_suggestion.local_prefix,
                      })}
                      onClick={onApplyMapping}
                    >
                      {applyingMapping ? t("Applying…") : t("Apply mapping & retry")}
                    </button>
                    {download.path_mapping_affected_count ? (
                      <span className="text-xs opacity-70">
                        {t.nt(
                          "Retries %{count} download",
                          "Retries %{count} downloads",
                          download.path_mapping_affected_count,
                        )}
                      </span>
                    ) : null}
                  </div>
                </>
              ) : (
                <Link to="/admin/path-mappings" className="link link-warning mt-2 inline-block">
                  {t("Add a path mapping")}
                </Link>
              )}
            </div>
          </div>
        )}

      {download.removal_error && (
        <div
          role="alert"
          className="alert alert-error alert-soft items-start"
          id="download-detail-removal-error"
        >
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
            <DetailRow
              label={t("Failure reason")}
              value={failureReasonLabel(t, download.client_failure_category)}
            />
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

      {download.download_client && <FilesPanel key={download.id} download={download} />}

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
                <span className="ml-1 text-base-content/60">
                  {formatDisplay(at, "datetime", display)}
                </span>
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
              value={
                download.import_next_retry_at
                  ? formatNextRetry(t, download.import_next_retry_at)
                  : null
              }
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

function DetailRow({
  label,
  value,
  mono = false,
}: {
  label: string;
  value: string | null | undefined;
  mono?: boolean;
}) {
  if (value === null || value === undefined || value === "" || value === "false") {
    return null;
  }
  return (
    <>
      <dt className="text-base-content/60">{label}</dt>
      <dd className={`break-all ${mono ? "font-mono text-xs" : ""}`}>{value}</dd>
    </>
  );
}
