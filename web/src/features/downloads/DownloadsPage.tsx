import { useInfiniteQuery, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useRouter, useSearch } from "@tanstack/react-router";
import { useEffect, useMemo, useState } from "react";
import { canEditMedia, useMe } from "../../app/auth";
import { useTimeDisplay } from "../../app/timeDisplay";
import { type Flash, showFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { ApiFailure, errorText, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  adoptUnmatchedTorrent,
  applyPathMapping,
  builtInDiskQuery,
  clearCompleted,
  clearRemovedClient,
  clientsQuery,
  type DownloadView,
  dismissDownload,
  downloadHistoryQuery,
  downloadsKeys,
  downloadsListQuery,
  keepWaiting,
  listMatchFiles,
  type MatchFiles,
  pauseDownload,
  type RetryKind,
  rejectDownload,
  removeDownload,
  removeUnmatchedTorrent,
  rescanUnmatchedTorrents,
  resumeDownload,
  retryDownload,
  retryRemoval,
  StatusFailure,
  type UnmatchedTorrent,
  unmatchedTorrentsQuery,
} from "./api";
import { LowDiskAlert } from "./BuiltInPanel";
import { DetailDrawer } from "./DetailDrawer";
import {
  busyText,
  displayTitle,
  importedClientSilent,
  importedInClient,
  isRemoving,
  rowState,
  statusLabel,
  summaryOf,
} from "./format";
import { HistoryActions, HistoryTab } from "./HistoryTab";
import { HeroIcon } from "./heroIcons";
import {
  buildIssues,
  issueCounts,
  issueKind,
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
import { parseQueueSearch, type QueueSearch, queuePath, statusKeys } from "./queueSearch";
import { type MatchMode, RematchDialog } from "./RematchDialog";
import { SegmentedControl } from "./Segmented";
import { removalWarning } from "./seedingGoal";
import { sortUnmatched, UnmatchedTab } from "./UnmatchedTab";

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
  // A selection belongs to the list it was made in: another tab, view, filter or search drops it.
  const listPath = queuePath(state, { download: null });
  const [selectionPath, setSelectionPath] = useState(listPath);
  if (selectionPath !== listPath) {
    setSelectionPath(listPath);
    setSelectedIds(new Set());
    setSelectionMode(false);
  }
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
    | { torrent: UnmatchedTorrent; kind: "clear"; deleteFiles: boolean }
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

  useEffect(() => {
    document.title = `${t("Downloads")} · Mydia`;
  }, [t]);

  const query = useQuery(downloadsListQuery("current"));
  const lowDisk = useQuery(builtInDiskQuery());
  const scan = useQuery(unmatchedTorrentsQuery());
  const allRows = query.data ?? [];
  const history = useInfiniteQuery({
    ...downloadHistoryQuery(state.q, state.client),
    enabled: state.tab === "history",
  });
  const historyPages = history.data?.pages ?? [];
  const historyEntries = historyPages.flatMap((page) => page.data);
  const historyClients = historyPages[0]?.clients ?? [];
  const refresh = () => queryClient.invalidateQueries({ queryKey: downloadsKeys.lists() });

  const dirtyFlash = (kind: Flash["kind"], text: string) => showFlash({ kind, text });

  const actionError = (e: unknown, fallback: string) => {
    const message = e instanceof ApiFailure ? e.message : "";
    if (message === "Download not found") {
      dirtyFlash("error", t("That download no longer exists."));
    } else if (message === "removal_in_progress") {
      dirtyFlash("info", t("The last removal attempt is still finishing. Try again shortly."));
    } else if (message === "already_imported") {
      dirtyFlash("error", t("That download was already imported"));
    } else if (message === "pause_removes_download") {
      dirtyFlash(
        "error",
        t("Not paused: Remove After Import is on, so Mydia would delete the stopped torrent."),
      );
      void refresh();
    } else {
      dirtyFlash("error", fallback);
    }
  };

  const pause = useMutation({
    mutationFn: (download: DownloadView) => pauseDownload(download.id),
    onSuccess: (_, download) => {
      dirtyFlash("info", download.imported_at ? t("Seeding paused") : t("Download paused"));
      void refresh();
    },
    onError: (e) =>
      actionError(e, t("Failed to pause download: %{reason}", { reason: errorText(e, "unknown") })),
  });

  const resume = useMutation({
    mutationFn: (download: DownloadView) => resumeDownload(download.id),
    onSuccess: (_, download) => {
      dirtyFlash("info", download.imported_at ? t("Seeding resumed") : t("Download resumed"));
      void refresh();
    },
    onError: (e) =>
      actionError(
        e,
        t("Failed to resume download: %{reason}", { reason: errorText(e, "unknown") }),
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
      const code = e instanceof ApiFailure ? e.message : null;
      if (code === "already_imported") {
        dirtyFlash("error", t("That download was already imported"));
      } else if (vars.kind === "import") {
        dirtyFlash("error", busyText(t, code) ?? t("Failed to retry import"));
      } else {
        dirtyFlash(
          "error",
          t("Failed to retry download: %{reason}", { reason: errorText(e, "unknown") }),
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
        dirtyFlash(
          "error",
          t("Couldn't add the mapping: %{reason}", { reason: serverText(message) }),
        );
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
      // An import keeps its record and only loses what was wrong with it.
      const kept =
        state.tab === "issues" && allRows.some((row) => row.id === id && row.imported_at != null);
      dirtyFlash("info", kept ? t("Issue dismissed") : t("Download removed from history"));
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
    onSuccess: ({ cleared, failed }, deleteFiles) => {
      if (failed > 0) {
        dirtyFlash(
          "error",
          t.nt(
            "%{count} completed download could not be removed from its client",
            "%{count} completed downloads could not be removed from their client",
            failed,
            { count: failed },
          ),
        );
      } else {
        dirtyFlash(
          "info",
          deleteFiles
            ? t.nt(
                "Removed %{count} completed download from its client and deleted its files from disk",
                "Removed %{count} completed downloads from their client and deleted their files from disk",
                cleared,
                { count: cleared },
              )
            : t.nt(
                "Removed %{count} completed download from its client",
                "Removed %{count} completed downloads from their client",
                cleared,
                { count: cleared },
              ),
        );
      }
      setClearOpen(false);
      setClearDeleteFiles(false);
      void refresh();
    },
    onError: (e) => {
      dirtyFlash("error", errorText(e, t("An error occurred")));
      setClearOpen(false);
      setClearDeleteFiles(false);
      void refresh();
    },
  });

  const refreshScan = () => queryClient.invalidateQueries({ queryKey: downloadsKeys.unmatched() });
  const torrentVanished = () => {
    dirtyFlash("error", t("That torrent is no longer in the client"));
    void refreshScan();
  };

  const adopt = useMutation({
    mutationFn: (vars: { torrentId: string; mediaItemId: string }) =>
      adoptUnmatchedTorrent(vars.torrentId, vars.mediaItemId),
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
      removeUnmatchedTorrent(vars.id, vars.deleteFiles),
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
    mutationFn: rescanUnmatchedTorrents,
    onSuccess: (data) => {
      queryClient.setQueryData(downloadsKeys.unmatched(), data);
      dirtyFlash("info", t("Rescanned download clients"));
    },
    onError: (e) => dirtyFlash("error", errorText(e, t("An error occurred"))),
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
        : actionError(e, errorText(e, t("An error occurred"))),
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
  const issues = useMemo(() => buildIssues(t, allRows), [t, allRows]);
  const counts = useMemo(() => issueCounts(issues), [issues]);
  const removedGroups = useMemo(() => removedClientGroups(allRows), [allRows]);
  const importedRows = useMemo(() => allRows.filter(importedInClient), [allRows]);
  const silentClients = [
    ...new Set(allRows.filter(importedClientSilent).map((row) => row.download_client)),
  ].sort();
  const viewRows = view === "imported" ? importedRows : activeRows;

  const unmatched = useMemo(() => sortUnmatched(scan.data?.torrents ?? []), [scan.data]);
  const clientOptions = useMemo(() => {
    const names = new Set(unmatched.map((torrent) => torrent.client));
    for (const row of allRows) {
      if (row.download_client) {
        names.add(row.download_client);
      }
    }
    return [...names].sort();
  }, [allRows, unmatched]);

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

  const filteredUnmatched = useMemo(
    () =>
      unmatched.filter(
        (torrent) =>
          (state.client == null || torrent.client === state.client) &&
          matchesQuery([torrent.title, torrent.parsed_title ?? null], state.q),
      ),
    [unmatched, state.client, state.q],
  );

  const summary = useMemo(() => summaryOf(activeRows), [activeRows]);
  const clearableCount = importedRows.filter((row) => row.removal_requested_at == null).length;
  const detailRows = state.tab === "history" ? historyEntries : allRows;
  const detailDownload = detailId ? (detailRows.find((row) => row.id === detailId) ?? null) : null;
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
    onError: (e) => dirtyFlash("error", errorText(e, t("An error occurred"))),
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
    if (filtersActive) {
      return {
        icon: "funnel",
        title: t("No downloads match"),
        description: t("Try a different search or clear the filters."),
        clear: true,
      };
    }
    if (state.tab === "unmatched") {
      return scan.data?.scanned_at
        ? {
            icon: "inbox-stack",
            title: t("Nothing unmatched"),
            description: t(
              "Torrents in your download clients without a title in your library will appear here",
            ),
            clear: false,
          }
        : {
            icon: "inbox-stack",
            title: t("Not checked yet"),
            description: t("Mydia looks for unmatched torrents every 2 minutes."),
            clear: false,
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
    if (state.tab === "history") {
      return {
        icon: "clock",
        title: t("No imports yet"),
        description: t("Everything Mydia imports from a download client will be listed here"),
        clear: false,
      };
    }
    if (view === "imported") {
      return {
        icon: "check-circle",
        title: t("No imported downloads"),
        description: t("Imported downloads that are still in a download client will appear here"),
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

  const list = state.tab === "unmatched" ? scan : state.tab === "history" ? history : query;
  const ready = !list.isLoading && !list.isError;
  const downloadsEmpty = filteredRows.length === 0;
  const listEmpty =
    state.tab === "issues"
      ? filteredIssues.length === 0 && (filtersActive || removedGroups.length === 0)
      : state.tab === "unmatched"
        ? filteredUnmatched.length === 0
        : state.tab === "history"
          ? historyEntries.length === 0
          : downloadsEmpty;
  const selectable: DownloadView[] =
    state.tab === "downloads"
      ? filteredRows
      : state.tab === "issues"
        ? filteredIssues.map((issue) => issue.download)
        : [];
  // A selected row that left the list since is out of the user's sight, so no bulk action takes it.
  const selected = selectable.filter((row) => selectedIds.has(row.id));

  const toggleSelectAll = () => {
    if (selectionMode && selected.length > 0) {
      setSelectedIds(new Set());
      setSelectionMode(false);
    } else {
      setSelectedIds(new Set(selectable.map((row) => row.id)));
      setSelectionMode(true);
    }
  };
  const toggleSelect = (id: string) => {
    const next = new Set(selected.map((row) => row.id));
    if (!next.delete(id)) {
      next.add(id);
    }
    setSelectedIds(next);
    setSelectionMode(true);
  };
  /** Runs `action` on every selected row and reports how many were done, failed and skipped (null). */
  const batch = async (
    action: (row: DownloadView) => Promise<unknown> | null,
    whenGone: "done" | "skipped",
    done: (count: number) => string,
  ) => {
    const outcomes = await Promise.all(
      selected.map(async (row) => {
        const running = action(row);
        if (running == null) {
          return "skipped";
        }
        try {
          await running;
          return "done";
        } catch (e) {
          return e instanceof ApiFailure && e.message === "Download not found"
            ? whenGone
            : "failed";
        }
      }),
    );
    const count = (outcome: string) => outcomes.filter((o) => o === outcome).length;
    const failed = count("failed");
    const skipped = count("skipped");
    const parts = [done(count("done"))];
    if (failed > 0) {
      parts.push(
        t.npt("bulk action", "%{count} failed", "%{count} failed", failed, { count: failed }),
      );
    }
    if (skipped > 0) {
      parts.push(
        t.npt("bulk action", "%{count} skipped", "%{count} skipped", skipped, { count: skipped }),
      );
    }
    dirtyFlash(failed > 0 ? "error" : "info", parts.join(", "));
    setSelectedIds(new Set());
    setSelectionMode(false);
    void refresh();
  };
  // Only import and download failures have a retry. A regrab deletes the row first, so nothing else may get one.
  const batchRetry = () =>
    batch(
      (row) => {
        const kind = issueKind(row);
        // An unresolved download can have a file that failed as well, which its kind does not show.
        if (kind === "import_failed" || (kind === "unresolved" && row.import_failed_at != null)) {
          return retryDownload(row.id, "import");
        }
        return kind === "download_failed" ? retryDownload(row.id, "regrab") : null;
      },
      "skipped",
      (count) => t.nt("Retried %{count} issue", "Retried %{count} issues", count, { count }),
    );
  const batchDismiss = () => {
    if (!window.confirm(t("Dismiss selected issues?"))) {
      return;
    }
    void batch(
      (row) => dismissDownload(row.id),
      "skipped",
      (count) => t.nt("Dismissed %{count} issue", "Dismissed %{count} issues", count, { count }),
    );
  };
  const batchDelete = () => {
    const message = t.nt(
      "Delete %{count} selected download? Its files in the download client are deleted too.",
      "Delete %{count} selected downloads? Their files in the download client are deleted too.",
      selected.length,
      { count: selected.length },
    );
    if (!window.confirm(message)) {
      return;
    }
    void batch(
      (row) => removeDownload(row.id, "clear", true),
      "done",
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

  const actionsFor = (download: DownloadView, context: "row" | "drawer") => (
    <DownloadActions
      download={download}
      context={context}
      onDetails={context === "row" ? () => setDetailId(download.id) : undefined}
      onPause={() => pause.mutate(download)}
      onResume={() => resume.mutate(download)}
      onCancel={() => setRemoveConfirm({ download, kind: "cancel", deleteFiles: true })}
      onClear={() => setRemoveConfirm({ download, kind: "clear", deleteFiles: true })}
      onRematch={
        canEdit && rematchEligible(download) ? () => openRematch(download, "postimport") : undefined
      }
      onChangeMatch={canEdit ? () => openRematch(download, "inflight") : undefined}
    />
  );

  const historyActionsFor = (download: DownloadView, context: "history" | "drawer") => (
    <HistoryActions
      download={download}
      context={context}
      onDetails={context === "history" ? () => setDetailId(download.id) : undefined}
      onRematch={
        canEdit && rematchEligible(download) ? () => openRematch(download, "postimport") : undefined
      }
      onShowImported={() =>
        go({
          tab: "downloads",
          view: "imported",
          q: displayTitle(download),
          client: null,
          download: null,
        })
      }
      onRemove={canEdit ? () => setDismissTarget(download) : undefined}
    />
  );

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
        {selectionMode && selected.length > 0 ? (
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
      key: "unmatched" as const,
      label: t("Unmatched"),
      icon: "inbox-stack",
      count: unmatched.length,
    },
    { key: "history" as const, label: t("History"), icon: "clock", count: 0 },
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
            disabled={query.isFetching || history.isFetching}
            onClick={() => {
              void query.refetch();
              void clients.refetch();
              void scan.refetch();
              if (state.tab === "history") {
                void history.refetch();
              }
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

      {state.tab !== "history" && <StatsBar summary={summary} />}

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
                  count: importedRows.length,
                  title: t.nt(
                    "%{count} imported download is still in its client",
                    "%{count} imported downloads are still in their client",
                    importedRows.length,
                    { count: importedRows.length },
                  ),
                },
              ]}
            />
          )}
          <FilterBar
            state={state}
            clients={state.tab === "history" ? historyClients : clientOptions}
            statuses={state.tab === "downloads" ? statusKeys(view) : []}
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

        {selected.length > 0 && (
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
                  selected.length,
                  {
                    count: selected.length,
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

        {list.isLoading && (
          <p className="py-8 text-center text-base-content/60">{t("Loading downloads…")}</p>
        )}

        {list.isError && (
          <div role="alert" className="alert alert-error mb-4">
            <span>{t("Failed to load downloads")}</span>
            <button type="button" className="btn btn-sm" onClick={() => void list.refetch()}>
              {t("Retry")}
            </button>
          </div>
        )}

        {state.tab === "downloads" && view === "imported" && silentClients.length > 0 && (
          <div id="imported-failed-clients" className="alert alert-warning mb-4">
            <HeroIcon name="exclamation-triangle" className="w-5 h-5" />
            <span>
              {t("Could not read %{clients}. This list may be incomplete.", {
                clients: silentClients.join(", "),
              })}
            </span>
          </div>
        )}

        {ready && listEmpty && (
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

        {ready && state.tab === "downloads" && !downloadsEmpty && (
          <ul id="downloads-list" className="list -mx-3 sm:-mx-4">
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
                actions={actionsFor(download, "row")}
              />
            ))}
          </ul>
        )}

        {ready && state.tab === "issues" && (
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
            <ul id="issues-list" className="list -mx-3 sm:-mx-4">
              {filteredIssues.map((issue) => (
                <IssueRow
                  key={issue.id}
                  issue={issue}
                  clientUrl={issue.client ? clientUrls[issue.client] : undefined}
                  selectionMode={selectionMode}
                  selected={selectedIds.has(issue.id)}
                  onToggleSelect={() => toggleSelect(issue.id)}
                  onOpen={() => setDetailId(issue.id)}
                  onMatchFiles={() => openMatchFiles.mutate(issue.download)}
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
                />
              ))}
            </ul>
          </div>
        )}

        {ready && state.tab === "unmatched" && (
          <UnmatchedTab
            torrents={filteredUnmatched}
            failedClients={scan.data?.failed_clients ?? []}
            clientUrls={clientUrls}
            canEdit={canEdit}
            rescanning={rescan.isPending}
            searchOpenFor={searchOpenFor}
            matching={adopt.isPending}
            onRescan={() => rescan.mutate()}
            onToggleSearch={toggleSearch}
            onMatch={(torrentId, mediaItemId) => adopt.mutate({ torrentId, mediaItemId })}
            onRemove={(torrent) => setRemoveConfirm({ torrent, kind: "clear", deleteFiles: false })}
          />
        )}

        {ready && state.tab === "history" && !listEmpty && (
          <HistoryTab
            entries={historyEntries}
            display={display}
            clientUrls={clientUrls}
            actions={(download) => historyActionsFor(download, "history")}
            hasMore={history.hasNextPage}
            loadingMore={history.isFetchingNextPage}
            onLoadMore={() => void history.fetchNextPage()}
          />
        )}
      </TabBar>

      {detailDownload && (
        <DetailDrawer
          download={detailDownload}
          clientUrl={
            detailDownload.download_client ? clientUrls[detailDownload.download_client] : undefined
          }
          actions={
            isRemoving(detailDownload)
              ? null
              : state.tab === "history"
                ? historyActionsFor(detailDownload, "drawer")
                : actionsFor(detailDownload, "drawer")
          }
          onApplyMapping={applyMappingAction(detailDownload.path_mapping_suggestion)}
          applyingMapping={applyMapping.isPending}
          onClose={() => setDetailId(null)}
        />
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
              : "torrent" in removeConfirm
                ? t("Remove %{title} from the download client?", { title: removeTitle ?? "" })
                : t("Remove %{title} from the download client? It stays in the history.", {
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
          title={t("Remove from history")}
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
              {t("Remove")}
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
              "This removes %{count} completed download from its download client.",
              "This removes %{count} completed downloads from their download client.",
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
              disabled={clear.isPending || clearableCount === 0}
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
