import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useSearch } from "@tanstack/react-router";
import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../../api/client";
import { registerEventInvalidations, useEventPayload } from "../../app/events";
import { type Flash, useFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { Modal } from "../accounts/adminUi";
import { errorMessage } from "../accounts/messages";
import { ImportMatchModal } from "./ImportMatchModal";
import { GroupMembers } from "./ImportMembers";
import { ImportSummary } from "./ImportSummary";
import { Icon } from "./icons";
import {
  type BandKey,
  bandBadgeClass,
  bandBadgeLabel,
  bandChipLabel,
  bandCount,
  type CandidatePage,
  type CandidateStatus,
  clearedMessage,
  deleteSummary,
  disagreementLabel,
  emptySelection,
  type Group,
  groupDomKey,
  groupErrorLabel,
  type ImportRun,
  importKey,
  isSelected,
  type LibraryCount,
  type LibraryCounts,
  libraryLabel,
  outcomeAlertClass,
  outcomeErrorLabel,
  outcomeIcon,
  outcomeLabel,
  PAGE_SIZE,
  phaseLabel,
  queueMessage,
  type ReviewBand,
  resolveLibraryId,
  type Selection,
  selectAllMatchingSelection,
  selectionCount,
  selectionPayload,
  selectPageSelection,
  statusForBand,
  suggestionLine,
  type T,
  toggleSelection,
} from "./importModel";
import { useDebouncedValue } from "./useDebouncedValue";

registerEventInvalidations("library.import_run_updated", [[...importKey]]);
registerEventInvalidations("library.import_candidates_changed", [[...importKey]]);

const librariesKey = [...importKey, "libraries"] as const;
const activeRunsKey = [...importKey, "runs", "active"] as const;
const AUTO_IMPORT_KEY = "mydia:auto-import-confident-matches";
const EMPTY_GROUPS: Group[] = [];

function readAutoImport(): boolean {
  try {
    const saved = window.localStorage.getItem(AUTO_IMPORT_KEY);
    return saved === null ? true : saved === "true";
  } catch {
    return true;
  }
}

async function fetchLibraries(): Promise<LibraryCounts> {
  const { data, error, response } = await api.GET("/api/v1/library/import/libraries");
  if (!response.ok || !data) {
    throw new Error("could not load import libraries", { cause: error });
  }
  return data;
}

async function fetchActiveRuns(): Promise<ImportRun[]> {
  const { data, error, response } = await api.GET("/api/v1/library/import/runs/active");
  if (!response.ok || !data) {
    throw new Error("could not load active import runs", { cause: error });
  }
  return data;
}

async function fetchCandidates(
  libraryPathId: string,
  status: CandidateStatus,
  band: ReviewBand,
  q: string,
): Promise<CandidatePage> {
  const { data, error, response } = await api.GET("/api/v1/library/import/candidates", {
    params: {
      query: {
        library_path_id: libraryPathId,
        status,
        band,
        q: q.trim() ? q : undefined,
        limit: 1,
      },
    },
  });
  if (!response.ok || !data) {
    throw new Error("could not load import candidates", { cause: error });
  }
  return data;
}

type DeleteConfirm = {
  selection: Selection;
  libraryPathId: string;
  status: CandidateStatus;
  band: ReviewBand;
  q: string;
  files: number;
  groups: number;
};

function cloneSelection(selection: Selection): Selection {
  if (selection.mode === "none") {
    return selection;
  }
  if (selection.mode === "page") {
    return { mode: "page", keys: new Set(selection.keys) };
  }
  return { mode: "filter", excluded: new Set(selection.excluded) };
}

/** `/import`: start/watch/stop an import run, then review grouped candidates (`ImportMediaLive.Index`). */
export function ImportPage() {
  const t = useT();
  const showFlash = useFlash();
  const queryClient = useQueryClient();
  const searchParams = useSearch({ strict: false }) as Record<string, unknown>;

  const [selectedChoice, setSelectedChoice] = useState<string | null>(null);
  const [band, setBand] = useState<BandKey>("all");
  const [searchInput, setSearchInput] = useState("");
  const debouncedSearch = useDebouncedValue(searchInput, 300);
  const [pageIndex, setPageIndex] = useState(0);
  const [selection, setSelection] = useState<Selection>(emptySelection());
  const [expandedIds, setExpandedIds] = useState<Set<string>>(new Set());
  const [expandedGroup, setExpandedGroup] = useState<string | null>(null);
  const prevPageKeys = useRef<Set<string>>(new Set());
  const [matchTarget, setMatchTarget] = useState<Group | null>(null);
  const [deleteConfirm, setDeleteConfirm] = useState<DeleteConfirm | null>(null);
  const [autoImport, setAutoImport] = useState(readAutoImport);
  const [scanCompleteRunId, setScanCompleteRunId] = useState<string | null>(null);
  const scanTimer = useRef<number | null>(null);

  useEffect(() => {
    document.title = `${t("Import Media")} · Mydia`;
  }, [t]);

  const librariesQuery = useQuery({ queryKey: librariesKey, queryFn: fetchLibraries });
  const activeRunsQuery = useQuery({ queryKey: activeRunsKey, queryFn: fetchActiveRuns });
  // Tab labels are the libraries' names (`LibraryPath.display_name/1`), not their path's last segment.
  const optionsQuery = useQuery({
    queryKey: ["library", "import", "library-options"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/settings/library-paths/options");
      if (error || !data) {
        throw new Error("could not load libraries", { cause: error });
      }
      return data;
    },
    staleTime: 60_000,
    retry: false,
  });
  const labelOf = (library: Parameters<typeof libraryLabel>[0]) =>
    optionsQuery.data?.find((o) => o.id === library.library_path_id)?.label ??
    libraryLabel(library);

  const libraries: LibraryCount[] = librariesQuery.data?.libraries ?? [];
  const resolvedId = resolveLibraryId(libraries, searchParams);
  const selectedId =
    selectedChoice && libraries.some((l) => l.library_path_id === selectedChoice)
      ? selectedChoice
      : resolvedId;
  const selectedLibrary = libraries.find((l) => l.library_path_id === selectedId) ?? null;
  const activeRuns = activeRunsQuery.data ?? [];
  const activeRunForSelected = activeRuns.find((r) => r.library_path_id === selectedId) ?? null;
  const activeRunsByLibrary = useMemo(
    () => new Map(activeRuns.map((r) => [r.library_path_id, r])),
    [activeRuns],
  );

  const selectedIdRef = useRef<string | null>(null);
  selectedIdRef.current = selectedId;

  useEventPayload("library.import_run_updated", (payload) => {
    const run = (payload as { run?: ImportRun } | null)?.run;
    if (!run) {
      return;
    }
    if (run.status === "done" && selectedIdRef.current === run.library_path_id) {
      setScanCompleteRunId(run.id);
      if (scanTimer.current) {
        window.clearTimeout(scanTimer.current);
      }
      scanTimer.current = window.setTimeout(() => setScanCompleteRunId(null), 5000);
    }
  });
  useEffect(
    () => () => {
      if (scanTimer.current) {
        window.clearTimeout(scanTimer.current);
      }
    },
    [],
  );

  const runScopedReady = activeRunsQuery.isSuccess && !activeRunForSelected;

  const lastRunQuery = useQuery({
    queryKey: [...importKey, "runs", "last", selectedId],
    queryFn: async () => {
      if (!selectedId) {
        throw new Error("no library selected");
      }
      const { data, error, response } = await api.GET("/api/v1/library/import/runs/last", {
        params: { query: { library_path_id: selectedId } },
      });
      if (!response.ok) {
        throw new Error("could not load last run", { cause: error });
      }
      return data ?? null;
    },
    enabled: !!selectedId && runScopedReady && activeRunsQuery.isSuccess,
  });

  const statusInfo = statusForBand(band);
  const candidatesQuery = useQuery({
    queryKey: [
      ...importKey,
      "candidates",
      selectedId,
      statusInfo.status,
      statusInfo.band,
      debouncedSearch,
    ],
    queryFn: () => {
      if (!selectedId) {
        throw new Error("no library selected");
      }
      return fetchCandidates(selectedId, statusInfo.status, statusInfo.band, debouncedSearch);
    },
    enabled: !!selectedId && runScopedReady && activeRunsQuery.isSuccess,
  });

  const groups = candidatesQuery.data?.groups ?? EMPTY_GROUPS;
  const bandCounts = candidatesQuery.data?.band_counts;
  const matchingCount = groups.length;
  const totalPages = Math.max(1, Math.ceil(groups.length / PAGE_SIZE));
  const currentPage = Math.min(pageIndex, totalPages - 1);
  const pageGroups = useMemo(
    () => groups.slice(currentPage * PAGE_SIZE, (currentPage + 1) * PAGE_SIZE),
    [groups, currentPage],
  );
  const selectedCount = selectionCount(selection, groups);
  const pageCount = pageGroups.length;
  const outcomeRun =
    lastRunQuery.data &&
    (lastRunQuery.data.status === "failed" || lastRunQuery.data.status === "stopped")
      ? lastRunQuery.data
      : null;

  const summaryRun =
    lastRunQuery.data?.mode === "unattended" &&
    (lastRunQuery.data.status === "done" || lastRunQuery.data.files_matched > 0)
      ? lastRunQuery.data
      : null;

  const lastDebouncedSearch = useRef(debouncedSearch);
  useEffect(() => {
    if (lastDebouncedSearch.current === debouncedSearch) {
      return;
    }
    lastDebouncedSearch.current = debouncedSearch;
    setPageIndex(0);
    setSelection(emptySelection());
    prevPageKeys.current = new Set();
    setExpandedIds(new Set());
    setExpandedGroup(null);
  }, [debouncedSearch]);

  useEffect(() => {
    if (!candidatesQuery.data) {
      return;
    }
    const pageKeys = new Set(pageGroups.map((g) => g.anchor_key));
    const prevKeys = prevPageKeys.current;
    setExpandedIds((prev) => {
      const next = new Set<string>();
      for (const group of pageGroups) {
        if (prevKeys.has(group.anchor_key)) {
          if (prev.has(group.anchor_key)) {
            next.add(group.anchor_key);
          }
        } else if (group.band !== "ready") {
          next.add(group.anchor_key);
        }
      }
      if (next.size === prev.size && [...next].every((k) => prev.has(k))) {
        return prev;
      }
      return next;
    });
    prevPageKeys.current = pageKeys;
    if (expandedGroup && !pageKeys.has(expandedGroup)) {
      setExpandedGroup(null);
    }
  }, [pageGroups, candidatesQuery.data, expandedGroup]);

  function refreshAll() {
    void queryClient.invalidateQueries({ queryKey: [...importKey] });
  }

  function flashError(error: unknown) {
    showFlash({
      kind: "error",
      text: serverText(errorMessage(error) ?? "") || t("An error occurred"),
    });
  }

  function resetExpansion() {
    prevPageKeys.current = new Set();
    setExpandedIds(new Set());
    setExpandedGroup(null);
  }

  function selectLibrary(id: string) {
    if (id === selectedId) {
      return;
    }
    setSelectedChoice(id);
    setPageIndex(0);
    setSelection(emptySelection());
    resetExpansion();
    setMatchTarget(null);
    setDeleteConfirm(null);
  }

  function selectBand(next: BandKey) {
    setBand(next);
    setPageIndex(0);
    setSelection(emptySelection());
    resetExpansion();
  }

  function changePage(next: number) {
    setPageIndex(Math.max(0, Math.min(next, totalPages - 1)));
    resetExpansion();
  }

  function toggleExpand(anchorKey: string) {
    if (expandedGroup === anchorKey) {
      setExpandedIds((prev) => {
        const next = new Set(prev);
        next.delete(anchorKey);
        return next;
      });
      setExpandedGroup(null);
      return;
    }
    setExpandedIds(new Set([anchorKey]));
    setExpandedGroup(anchorKey);
  }

  function updateAutoImport(checked: boolean) {
    setAutoImport(checked);
    try {
      window.localStorage.setItem(AUTO_IMPORT_KEY, checked ? "true" : "false");
    } catch {
      // Storage may be unavailable; the toggle still applies to this run.
    }
  }

  async function startRun() {
    if (!selectedId) {
      return;
    }
    const { data, error, response } = await api.POST("/api/v1/library/import/runs", {
      body: {
        library_path_id: selectedId,
        mode: autoImport ? "unattended" : "review",
      },
    });
    if (response.ok && data) {
      showFlash(null);
      setScanCompleteRunId(null);
      queryClient.setQueryData<ImportRun[]>(activeRunsKey, (old) => {
        const rest = (old ?? []).filter((r) => r.library_path_id !== data.library_path_id);
        return [...rest, data];
      });
      refreshAll();
      return;
    }
    if (response.status === 409) {
      showFlash({ kind: "error", text: t("That library is already being imported.") });
      return;
    }
    if (response.status === 422) {
      showFlash({ kind: "error", text: t("Only movie, TV and mixed libraries can be imported.") });
      return;
    }
    flashError(error);
  }

  async function stopRun() {
    if (!activeRunForSelected) {
      return;
    }
    const { data, error, response } = await api.POST("/api/v1/library/import/runs/{id}/stop", {
      params: { path: { id: activeRunForSelected.id } },
    });
    if (response.ok && data) {
      queryClient.setQueryData<ImportRun[]>(activeRunsKey, (old) =>
        old ? old.map((r) => (r.id === data.id ? data : r)) : old,
      );
      refreshAll();
      return;
    }
    refreshAll();
    if (response.status !== 422) {
      flashError(error);
    }
  }

  async function importAll() {
    if (!selectedId) {
      return;
    }
    if (
      !window.confirm(
        t("Import every matched result for this library? This includes lower-confidence matches."),
      )
    ) {
      return;
    }
    const { data, error, response } = await api.POST(
      "/api/v1/library/import/candidates/accept-all",
      { body: { library_path_id: selectedId } },
    );
    if (response.ok && data) {
      showFlash({ kind: "info", text: queueMessage(t, data.queued, data.skipped) });
      setSelection(emptySelection());
      refreshAll();
      return;
    }
    flashError(error);
  }

  async function clearResults() {
    if (!selectedId) {
      return;
    }
    if (
      !window.confirm(
        t(
          "Clear all unresolved scan results for this library? Dismissed decisions and imported media will not be removed.",
        ),
      )
    ) {
      return;
    }
    const { data, error, response } = await api.POST("/api/v1/library/import/clear", {
      body: { library_path_id: selectedId },
    });
    if (response.ok && data) {
      showFlash({ kind: "info", text: clearedMessage(t, data.candidates) });
      setScanCompleteRunId(null);
      setSelection(emptySelection());
      resetExpansion();
      setMatchTarget(null);
      setDeleteConfirm(null);
      refreshAll();
      return;
    }
    if (response.status === 409) {
      showFlash({ kind: "error", text: t("Stop this library's scan before clearing results.") });
      return;
    }
    flashError(error);
  }

  async function runBulk(action: "accept" | "dismiss" | "restore" | "rematch" | "cancel") {
    if (!selectedId) {
      return;
    }
    const payload = selectionPayload(selection, {
      libraryPathId: selectedId,
      status: statusInfo.status,
      band: statusInfo.band,
      q: debouncedSearch,
    });
    const done = () => {
      setSelection(emptySelection());
      refreshAll();
    };
    if (action === "accept") {
      const { data, error, response } = await api.POST("/api/v1/library/import/candidates/accept", {
        body: payload,
      });
      if (response.ok && data) {
        showFlash({ kind: "info", text: queueMessage(t, data.queued, data.skipped) });
        done();
      } else {
        flashError(error);
      }
      return;
    }
    if (action === "dismiss") {
      const { data, error, response } = await api.POST(
        "/api/v1/library/import/candidates/dismiss",
        { body: payload },
      );
      if (response.ok && data) {
        showFlash({
          kind: "info",
          text: t.nt("Dismissed %{count} group.", "Dismissed %{count} groups.", data.updated),
        });
        done();
      } else {
        flashError(error);
      }
      return;
    }
    if (action === "restore") {
      const { data, error, response } = await api.POST(
        "/api/v1/library/import/candidates/restore",
        { body: payload },
      );
      if (response.ok && data) {
        showFlash({
          kind: "info",
          text: t.nt(
            "Restored %{count} group to pending.",
            "Restored %{count} groups to pending.",
            data.updated,
          ),
        });
        done();
      } else {
        flashError(error);
      }
      return;
    }
    if (action === "rematch") {
      const { data, error, response } = await api.POST(
        "/api/v1/library/import/candidates/rematch",
        { body: payload },
      );
      if (response.ok && data) {
        showFlash({
          kind: "info",
          text: t.nt(
            "Queued %{count} group for re-matching.",
            "Queued %{count} groups for re-matching.",
            data.queued,
          ),
        });
        done();
      } else {
        flashError(error);
      }
      return;
    }
    const { data, error, response } = await api.POST("/api/v1/library/import/candidates/cancel", {
      body: payload,
    });
    if (response.ok && data) {
      showFlash({
        kind: "info",
        text: t.nt(
          "Returned %{count} group to review.",
          "Returned %{count} groups to review.",
          data.returned,
        ),
      });
      done();
    } else {
      flashError(error);
    }
  }

  async function openDeleteConfirm() {
    if (!selectedId) {
      return;
    }
    const payload = selectionPayload(selection, {
      libraryPathId: selectedId,
      status: statusInfo.status,
      band: statusInfo.band,
      q: debouncedSearch,
    });
    const { data, error, response } = await api.POST(
      "/api/v1/library/import/candidates/delete/count",
      { body: payload },
    );
    if (!response.ok || !data) {
      flashError(error);
      return;
    }
    if (data.files === 0) {
      setDeleteConfirm(null);
      showFlash({ kind: "info", text: t("Nothing in the selection can be deleted.") });
      return;
    }
    setDeleteConfirm({
      selection: cloneSelection(selection),
      libraryPathId: selectedId,
      status: statusInfo.status,
      band: statusInfo.band,
      q: debouncedSearch,
      files: data.files,
      groups: selectedCount,
    });
  }

  async function confirmDelete() {
    if (!deleteConfirm) {
      return;
    }
    const confirm = deleteConfirm;
    const payload = selectionPayload(confirm.selection, {
      libraryPathId: confirm.libraryPathId,
      status: confirm.status,
      band: confirm.band,
      q: confirm.q,
      expectedFiles: confirm.files,
    });
    const { data, error, response } = await api.POST("/api/v1/library/import/candidates/delete", {
      body: payload,
    });
    if (response.ok && data) {
      setDeleteConfirm(null);
      showFlash({
        kind: "info",
        text: t.nt(
          "Deleting %{count} file in the background.",
          "Deleting %{count} files in the background.",
          data.files,
        ),
      });
      setSelection(emptySelection());
      refreshAll();
      return;
    }
    if (response.status === 409) {
      const recountPayload = selectionPayload(confirm.selection, {
        libraryPathId: confirm.libraryPathId,
        status: confirm.status,
        band: confirm.band,
        q: confirm.q,
      });
      const recount = await api.POST("/api/v1/library/import/candidates/delete/count", {
        body: recountPayload,
      });
      if (recount.response.ok && recount.data) {
        if (recount.data.files === 0) {
          setDeleteConfirm(null);
          showFlash({ kind: "info", text: t("Nothing in the selection can be deleted.") });
        } else {
          setDeleteConfirm({
            ...confirm,
            files: recount.data.files,
            groups: selectionCount(confirm.selection, groups),
          });
          showFlash({
            kind: "error",
            text: t(
              "The selection changed since you confirmed. Check the new count before deleting.",
            ),
          });
        }
      } else {
        setDeleteConfirm(null);
        flashError(recount.error ?? error);
      }
      return;
    }
    setDeleteConfirm(null);
    const reason = serverText(errorMessage(error) ?? String(response.status));
    showFlash({ kind: "error", text: t("Could not queue the delete: %{reason}", { reason }) });
  }

  async function restoreGroup(group: Group) {
    if (!selectedId) {
      return;
    }
    const payload = selectionPayload(
      { mode: "page", keys: new Set([group.anchor_key]) },
      {
        libraryPathId: selectedId,
        status: "ignored",
        band: "all",
        q: debouncedSearch,
      },
    );
    const { data, error, response } = await api.POST("/api/v1/library/import/candidates/restore", {
      body: payload,
    });
    if (response.ok && data) {
      showFlash({
        kind: "info",
        text: data.updated > 0 ? t("Restored to pending.") : t("That group is no longer ignored."),
      });
      refreshAll();
      return;
    }
    flashError(error);
  }

  async function createLocalShow(group: Group) {
    if (!selectedId) {
      return;
    }
    const before = group.file_count;
    const { data, error, response } = await api.POST(
      "/api/v1/library/import/groups/{anchor_key}/local-show",
      {
        params: {
          path: { anchor_key: group.anchor_key },
          query: { library_path_id: selectedId },
        },
      },
    );
    if (response.ok && data) {
      let remaining = 0;
      const members = await api.GET("/api/v1/library/import/groups/{anchor_key}/members", {
        params: { path: { anchor_key: group.anchor_key }, query: { library_path_id: selectedId } },
      });
      if (members.response.ok && members.data) {
        remaining = members.data.total;
      }
      const title = group.display_title;
      const linked = Math.max(0, before - remaining);
      const text =
        remaining > 0
          ? t.nt(
              "Created %{title} and linked %{linked} of %{count} file. %{remaining} had no episode number.",
              "Created %{title} and linked %{linked} of %{count} files. %{remaining} had no episode number.",
              before,
              { title, linked, remaining },
            )
          : t("Created %{title} from the folder name.", { title });
      showFlash({ kind: "info", text });
      refreshAll();
      return;
    }
    if (response.status === 409) {
      showFlash({ kind: "info", text: t("That show was already created from this folder.") });
      return;
    }
    const reason = serverText(errorMessage(error) ?? String(response.status));
    showFlash({ kind: "error", text: t("Could not create the show: %{reason}", { reason }) });
  }

  const q = debouncedSearch;

  return (
    <div className="mx-auto flex max-w-5xl flex-col gap-6 p-4">
      <div className="flex items-center justify-between gap-4">
        <div>
          <h1 id="import-heading" className="text-3xl font-bold">
            {t("Import")}
          </h1>
          <p className="mt-1 text-sm text-base-content/70">
            {t(
              "Scan media folders, match titles against metadata providers, and organize into your library",
            )}
          </p>
        </div>
      </div>

      {librariesQuery.isError || activeRunsQuery.isError ? (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      ) : librariesQuery.isPending || (!!selectedId && activeRunsQuery.isPending) ? (
        <div className="flex justify-center p-8">
          {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
          <span className="loading loading-spinner loading-lg" aria-label={t("Loading...")} />
        </div>
      ) : (
        <>
          {libraries.length > 0 && (
            <div
              id="library-tabs"
              role="tablist"
              className="tabs tabs-box flex h-auto flex-wrap gap-1 rounded-xl border border-base-200 bg-base-200/60 p-1.5"
            >
              {libraries.map((library) => {
                const active = library.library_path_id === selectedId;
                const iconName =
                  library.library_type === "movies"
                    ? "film"
                    : library.library_type === "series"
                      ? "tv"
                      : "squares-2x2";
                return (
                  <button
                    key={library.library_path_id}
                    type="button"
                    id={`library-tab-${library.library_path_id}`}
                    role="tab"
                    aria-selected={active}
                    onClick={() => selectLibrary(library.library_path_id)}
                    className={`tab h-auto min-h-10 gap-2 rounded-lg px-3 py-2 transition-all ${
                      active
                        ? "tab-active bg-base-100 font-semibold text-primary shadow-sm"
                        : "text-base-content/65 hover:bg-base-100/60 hover:text-base-content"
                    }`}
                  >
                    <Icon name={iconName} className="h-4 w-4 opacity-70" />
                    <span className="max-w-52 truncate" title={library.path}>
                      {labelOf(library)}
                    </span>
                    {activeRunsByLibrary.has(library.library_path_id) && (
                      // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
                      <span
                        className="loading loading-spinner loading-xs text-primary"
                        aria-label={t("Scan in progress")}
                      />
                    )}
                    <span
                      className={`badge badge-sm ${
                        active ? "badge-primary font-bold text-primary-content" : "badge-ghost"
                      }`}
                    >
                      {library.pending}
                    </span>
                  </button>
                );
              })}
            </div>
          )}

          <section
            id="import-run-control"
            className={`rounded-box border border-base-200 bg-base-100 p-4 shadow-md sm:p-6 ${
              activeRunForSelected ? "flex min-h-80 flex-col justify-center" : ""
            }`}
          >
            {!selectedLibrary ? (
              <div className="alert alert-info">
                <Icon name="information-circle" className="h-5 w-5 shrink-0" />
                <span>
                  {t(
                    "There is no movie or TV library to import yet. Add one under Settings, then come back.",
                  )}
                </span>
              </div>
            ) : activeRunForSelected ? (
              <div className="mx-auto flex w-full max-w-3xl flex-col gap-6">
                <div className="text-center">
                  <div className="mx-auto mb-3 flex h-12 w-12 items-center justify-center rounded-2xl bg-primary/10 text-primary">
                    <span className="loading loading-spinner loading-md" />
                  </div>
                  <h2 className="text-2xl font-bold">{t("Scanning library")}</h2>
                  <p
                    className="mt-1 truncate text-sm text-base-content/60"
                    title={selectedLibrary.path}
                  >
                    {labelOf(selectedLibrary)}
                  </p>
                </div>
                <div id="run-progress" className="flex flex-col gap-4">
                  <div className="flex flex-wrap items-center justify-between gap-3">
                    <div className="flex items-center gap-2.5">
                      <span className="loading loading-spinner loading-sm text-primary" />
                      <span className="text-base font-semibold">
                        {phaseLabel(t, activeRunForSelected.phase)}
                      </span>
                      {activeRunForSelected.status === "stopping" && (
                        <span className="badge badge-warning badge-sm">{t("Stopping")}</span>
                      )}
                    </div>
                  </div>
                  {activeRunForSelected.current_file && (
                    <div className="flex items-center gap-2 truncate rounded-lg border border-base-200 bg-base-200/50 px-3 py-2 font-mono text-xs text-base-content/70">
                      <Icon name="document" className="h-3.5 w-3.5 shrink-0 opacity-50" />
                      <span className="truncate">{activeRunForSelected.current_file}</span>
                    </div>
                  )}
                  <div className="pt-1">
                    <button
                      id="stop-run-button"
                      type="button"
                      disabled={activeRunForSelected.status === "stopping"}
                      onClick={() => void stopRun()}
                      className="btn btn-outline btn-warning btn-sm"
                    >
                      <Icon name="stop" className="mr-1 h-4 w-4" /> {t("Stop and keep progress")}
                    </button>
                  </div>
                </div>
              </div>
            ) : (
              <div className="flex flex-col gap-5">
                {outcomeRun && (
                  <div id="run-outcome" className="flex flex-col gap-3">
                    <div
                      className={`alert flex items-center gap-2.5 px-4 py-3 shadow-sm ${outcomeAlertClass(
                        outcomeRun.status,
                      )}`}
                    >
                      <Icon name={outcomeIcon(outcomeRun.status)} className="h-5 w-5 shrink-0" />
                      <span className="font-semibold">{outcomeLabel(t, outcomeRun.status)}</span>
                    </div>
                    {outcomeRun.error && (
                      <div
                        role="alert"
                        className="alert alert-error alert-soft items-start text-xs"
                      >
                        <Icon name="exclamation-triangle" className="h-4 w-4 shrink-0" />
                        <div className="min-w-0">
                          <p className="mb-1.5 font-semibold">
                            {outcomeErrorLabel(t, outcomeRun.status)}
                          </p>
                          <pre className="break-all whitespace-pre-wrap rounded-lg border border-base-200 bg-base-100/90 p-2.5 font-mono text-xs text-base-content/90">
                            {outcomeRun.error}
                          </pre>
                        </div>
                      </div>
                    )}
                  </div>
                )}
                <form
                  id="start-run-form"
                  onSubmit={(e) => {
                    e.preventDefault();
                    void startRun();
                  }}
                  className="flex flex-col gap-4 sm:flex-row sm:items-center"
                >
                  <input
                    type="hidden"
                    name="library_path_id"
                    value={selectedLibrary.library_path_id}
                  />
                  <div className="min-w-0 flex-1">
                    <h2 className="text-lg font-bold">{t("Scan this library")}</h2>
                    <p
                      className="mt-1 truncate text-xs text-base-content/60"
                      title={selectedLibrary.path}
                    >
                      {labelOf(selectedLibrary)}
                    </p>
                  </div>
                  <label className="flex cursor-pointer items-center gap-3 rounded-xl border border-base-200 bg-base-200/40 px-3.5 py-2.5 transition-colors hover:bg-base-200">
                    <input
                      id="auto-import-toggle"
                      type="checkbox"
                      name="auto_import"
                      checked={autoImport}
                      onChange={(e) => updateAutoImport(e.target.checked)}
                      className="toggle toggle-primary toggle-sm"
                    />
                    <span className="text-sm font-medium">
                      {t("Automatically import confident matches in this run")}
                    </span>
                  </label>
                  <button id="start-run-button" type="submit" className="btn btn-primary">
                    <Icon name="play" className="mr-1.5 h-4 w-4" /> {t("Start scan")}
                  </button>
                </form>
              </div>
            )}
          </section>

          {!activeRunForSelected && summaryRun && (
            <ImportSummary key={summaryRun.id} run={summaryRun} />
          )}

          {!activeRunForSelected && (
            <section id="review-section" className="mt-2 flex flex-col gap-4">
              <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-3">
                <div className="min-w-60 flex-1">
                  <div id="review-heading" className="flex items-center gap-2.5">
                    <h2 className="text-xl font-bold">{t("Review")}</h2>
                    {scanCompleteRunId && (
                      <span
                        id="scan-complete-status"
                        className="badge badge-success badge-sm gap-1"
                      >
                        <Icon name="check" className="h-3.5 w-3.5" /> {t("Scan complete")}
                      </span>
                    )}
                  </div>
                  <p className="mt-0.5 text-sm text-base-content/60">
                    {t("Confirm matches before they are added to the selected library.")}
                  </p>
                </div>
                {selectedLibrary && (
                  <div id="review-actions" className="flex shrink-0 items-center gap-2">
                    <button
                      id="import-all-results"
                      type="button"
                      onClick={() => void importAll()}
                      className="btn btn-primary btn-sm"
                    >
                      <Icon name="check-circle" className="h-4 w-4" /> {t("Import All")}
                    </button>
                    <button
                      id="clear-scan-results"
                      type="button"
                      onClick={() => void clearResults()}
                      className="btn btn-ghost btn-sm text-error"
                    >
                      <Icon name="trash" className="h-4 w-4" /> {t.pt("scan results", "Clear")}
                    </button>
                  </div>
                )}
              </div>

              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="filter flex flex-wrap items-center gap-1.5">
                  {(
                    ["all", "ready", "needs_attention", "no_match", "queued", "ignored"] as const
                  ).map((b) => {
                    const active = band === b;
                    return (
                      <button
                        key={b}
                        type="button"
                        id={`band-${b.replace("_", "-")}`}
                        aria-pressed={active}
                        onClick={() => selectBand(b)}
                        className={`btn btn-sm cursor-pointer gap-1.5 rounded-lg border ${
                          active
                            ? "btn-active btn-primary border-primary"
                            : "btn-ghost border-base-200 bg-base-100 hover:bg-base-200"
                        }`}
                      >
                        {bandChipLabel(t, b)}
                        <span
                          className={`badge badge-sm font-semibold ${
                            active ? "badge-primary-content text-primary" : "badge-ghost"
                          }`}
                        >
                          {bandCount(bandCounts, b)}
                        </span>
                      </button>
                    );
                  })}
                </div>

                <form
                  id="import-search-form"
                  onSubmit={(e) => e.preventDefault()}
                  className="ml-auto w-full sm:w-auto"
                >
                  <div className="relative">
                    <Icon
                      name="magnifying-glass"
                      className="absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 opacity-50"
                    />
                    <input
                      type="text"
                      name="q"
                      value={searchInput}
                      onChange={(e) => setSearchInput(e.target.value)}
                      placeholder={t("Search folder…")}
                      aria-label={t("Search folder…")}
                      className="input input-sm input-bordered w-full pl-9 sm:w-64"
                    />
                  </div>
                </form>
              </div>

              {(selectedCount > 0 || band !== "all" || q !== "") && (
                <div
                  id="bulk-bar"
                  className="alert alert-info flex flex-wrap items-center justify-between gap-3 px-4 py-2.5 shadow-sm"
                >
                  <div className="flex flex-wrap items-center gap-2.5">
                    <Icon name="check-circle" className="h-5 w-5 shrink-0" />
                    <span className="text-sm font-medium">
                      {t.nt("%{count} group selected", "%{count} groups selected", selectedCount)}
                    </span>
                    {pageCount > 0 && selectedCount < pageCount && (
                      <button
                        id="select-current-page"
                        type="button"
                        onClick={() =>
                          setSelection(selectPageSelection(pageGroups.map((g) => g.anchor_key)))
                        }
                        className="btn btn-ghost btn-xs underline hover:no-underline"
                      >
                        {t("Select page (%{count})", { count: pageCount })}
                      </button>
                    )}
                    {matchingCount > selectedCount && (
                      <button
                        id="select-all-matching"
                        type="button"
                        onClick={() => setSelection(selectAllMatchingSelection())}
                        className="btn btn-ghost btn-xs underline hover:no-underline"
                      >
                        {t.nt(
                          "Select all %{count} matching this filter",
                          "Select all %{count} matching this filter",
                          matchingCount,
                        )}
                      </button>
                    )}
                  </div>
                  <div className="ml-auto flex flex-wrap items-center gap-2">
                    {band === "ignored" ? (
                      <>
                        <button
                          id="restore-selected"
                          type="button"
                          disabled={selectedCount === 0}
                          onClick={() => void runBulk("restore")}
                          className="btn btn-neutral btn-sm"
                        >
                          <Icon name="arrow-uturn-left" className="mr-1 h-4 w-4" />{" "}
                          {t.nt("Restore %{count}", "Restore %{count}", selectedCount)}
                        </button>
                        <button
                          id="delete-selected"
                          type="button"
                          disabled={selectedCount === 0}
                          onClick={() => void openDeleteConfirm()}
                          className="btn btn-ghost btn-sm text-error"
                        >
                          <Icon name="trash" className="mr-1 h-4 w-4" /> {t("Delete files")}
                        </button>
                        <button
                          id="clear-selection"
                          type="button"
                          onClick={() => setSelection(emptySelection())}
                          className="btn btn-ghost btn-sm"
                        >
                          {t.pt("selection", "Clear")}
                        </button>
                      </>
                    ) : band === "queued" ? (
                      <>
                        <button
                          id="cancel-queued-selected"
                          type="button"
                          disabled={selectedCount === 0}
                          onClick={() => void runBulk("cancel")}
                          className="btn btn-outline btn-sm"
                        >
                          <Icon name="arrow-uturn-left" className="mr-1 h-4 w-4" />{" "}
                          {t("Return to review")}
                        </button>
                        <button
                          id="clear-selection"
                          type="button"
                          onClick={() => setSelection(emptySelection())}
                          className="btn btn-ghost btn-sm"
                        >
                          {t.pt("selection", "Clear")}
                        </button>
                      </>
                    ) : (
                      <>
                        <button
                          id="accept-selected"
                          type="button"
                          disabled={selectedCount === 0}
                          onClick={() => void runBulk("accept")}
                          className="btn btn-neutral btn-sm"
                        >
                          <Icon name="check" className="mr-1 h-4 w-4" />{" "}
                          {t.nt("Accept %{count}", "Accept %{count}", selectedCount)}
                        </button>
                        <button
                          id="rematch-selected"
                          type="button"
                          disabled={selectedCount === 0}
                          onClick={() => void runBulk("rematch")}
                          className="btn btn-outline btn-sm"
                        >
                          <Icon name="arrow-path" className="mr-1 h-4 w-4" /> {t("Re-match")}
                        </button>
                        <button
                          id="dismiss-selected"
                          type="button"
                          disabled={selectedCount === 0}
                          onClick={() => void runBulk("dismiss")}
                          className="btn btn-ghost btn-sm"
                        >
                          {t("Dismiss")}
                        </button>
                        <button
                          id="delete-selected"
                          type="button"
                          disabled={selectedCount === 0}
                          onClick={() => void openDeleteConfirm()}
                          className="btn btn-ghost btn-sm text-error"
                        >
                          <Icon name="trash" className="mr-1 h-4 w-4" /> {t("Delete files")}
                        </button>
                        <button
                          id="clear-selection"
                          type="button"
                          onClick={() => setSelection(emptySelection())}
                          className="btn btn-ghost btn-sm"
                        >
                          {t.pt("selection", "Clear")}
                        </button>
                      </>
                    )}
                  </div>
                </div>
              )}

              <div
                id="groups"
                className="list divide-base-200 overflow-hidden divide-y rounded-box border border-base-200 bg-base-100 shadow-md"
              >
                {candidatesQuery.isPending && selectedId ? (
                  <div className="p-12 text-center">
                    {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
                    <span
                      className="loading loading-spinner loading-md"
                      aria-label={t("Loading...")}
                    />
                  </div>
                ) : candidatesQuery.isError ? (
                  <div role="alert" className="alert alert-error m-4">
                    <span>{t("An error occurred")}</span>
                  </div>
                ) : pageGroups.length === 0 ? (
                  <div id="no-groups" className="p-12 text-center text-base-content/60">
                    <Icon
                      name="check-circle"
                      className="mx-auto mb-2 h-10 w-10 text-success opacity-30"
                    />
                    <p className="text-base font-medium text-base-content/80">
                      {t("Nothing to review")}
                    </p>
                    <p className="mt-1 text-xs text-base-content/50">
                      {t("Every file in this library is linked.")}
                    </p>
                  </div>
                ) : (
                  pageGroups.map((group) =>
                    band === "ignored" ? (
                      <IgnoredRow
                        key={group.anchor_key}
                        group={group}
                        selected={isSelected(selection, group.anchor_key)}
                        t={t}
                        onToggle={() => setSelection(toggleSelection(selection, group.anchor_key))}
                        onRestore={() => void restoreGroup(group)}
                      />
                    ) : (
                      <GroupRow
                        key={group.anchor_key}
                        group={group}
                        selected={isSelected(selection, group.anchor_key)}
                        expanded={expandedIds.has(group.anchor_key)}
                        active={expandedGroup === group.anchor_key}
                        libraryPathId={selectedId ?? ""}
                        t={t}
                        onToggle={() => setSelection(toggleSelection(selection, group.anchor_key))}
                        onExpand={() => toggleExpand(group.anchor_key)}
                        onMatch={() => setMatchTarget(group)}
                        onLocalShow={() => void createLocalShow(group)}
                        onFlash={showFlash}
                        onChanged={refreshAll}
                      />
                    ),
                  )
                )}
              </div>

              <div className="join self-center pt-2">
                <button
                  id="prev-page"
                  type="button"
                  className="join-item btn btn-sm"
                  disabled={currentPage === 0}
                  onClick={() => changePage(currentPage - 1)}
                >
                  <Icon name="chevron-left" className="mr-0.5 h-4 w-4" /> {t("Previous")}
                </button>
                <button
                  id="next-page"
                  type="button"
                  className="join-item btn btn-sm"
                  disabled={currentPage >= totalPages - 1}
                  onClick={() => changePage(currentPage + 1)}
                >
                  {t("Next")} <Icon name="chevron-right" className="ml-0.5 h-4 w-4" />
                </button>
              </div>
            </section>
          )}

          {matchTarget && selectedLibrary && (
            <ImportMatchModal
              key={matchTarget.anchor_key}
              libraryPathId={selectedLibrary.library_path_id}
              libraryType={selectedLibrary.library_type}
              group={matchTarget}
              onClose={() => setMatchTarget(null)}
              onResult={showFlash}
              onRefresh={refreshAll}
            />
          )}

          {deleteConfirm && (
            <Modal
              id="delete-files-modal"
              title={t("Delete files from disk")}
              onClose={() => setDeleteConfirm(null)}
            >
              <p id="delete-files-summary" className="text-sm">
                {deleteSummary(t, deleteConfirm.files, deleteConfirm.groups)}
              </p>
              <div className="modal-action">
                <button
                  type="button"
                  className="btn btn-ghost"
                  onClick={() => setDeleteConfirm(null)}
                >
                  {t("Cancel")}
                </button>
                <button
                  id="confirm-delete-files"
                  type="button"
                  className="btn btn-error"
                  onClick={() => void confirmDelete()}
                >
                  <Icon name="trash" className="h-4 w-4" /> {t("Delete files")}
                </button>
              </div>
            </Modal>
          )}
        </>
      )}
    </div>
  );
}

function IgnoredRow({
  group,
  selected,
  t,
  onToggle,
  onRestore,
}: {
  group: Group;
  selected: boolean;
  t: T;
  onToggle: () => void;
  onRestore: () => void;
}) {
  const domKey = groupDomKey(group.anchor_key);
  return (
    <div
      id={`group-${domKey}`}
      className="flex items-center justify-between gap-3 p-3.5 transition-colors hover:bg-base-200/40 sm:p-4"
    >
      <div className="flex min-w-0 flex-1 items-center gap-3">
        <input
          type="checkbox"
          className="checkbox checkbox-primary checkbox-sm shrink-0"
          checked={selected}
          onChange={onToggle}
          aria-label={t("Select %{title}", { title: group.display_title })}
        />
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <span className="truncate text-sm font-semibold opacity-70">{group.display_title}</span>
            <span className="badge badge-ghost badge-sm shrink-0">
              {t.nt("%{count} file", "%{count} files", group.file_count)}
            </span>
          </div>
          <p className="mt-0.5 truncate text-xs text-base-content/50">{suggestionLine(t, group)}</p>
        </div>
      </div>
      <button
        id={`restore-${domKey}`}
        type="button"
        onClick={onRestore}
        className="btn btn-outline btn-xs shrink-0"
      >
        <Icon name="arrow-uturn-left" className="mr-1 h-3.5 w-3.5" /> {t("Restore")}
      </button>
    </div>
  );
}

function GroupRow({
  group,
  selected,
  expanded,
  active,
  libraryPathId,
  t,
  onToggle,
  onExpand,
  onMatch,
  onLocalShow,
  onFlash,
  onChanged,
}: {
  group: Group;
  selected: boolean;
  expanded: boolean;
  active: boolean;
  libraryPathId: string;
  t: T;
  onToggle: () => void;
  onExpand: () => void;
  onMatch: () => void;
  onLocalShow: () => void;
  onFlash: (flash: Flash) => void;
  onChanged: () => void;
}) {
  const domKey = groupDomKey(group.anchor_key);
  const disagreement = disagreementLabel(t, group);
  const errorLabel = group.queue_error ? groupErrorLabel(t, group) : null;
  return (
    <div
      id={`group-${domKey}`}
      className="flex flex-col gap-2 p-3.5 transition-colors hover:bg-base-200/40 sm:p-4"
    >
      <div className="flex min-w-0 items-center gap-3">
        <input
          type="checkbox"
          className="checkbox checkbox-primary checkbox-sm shrink-0"
          checked={selected}
          onChange={onToggle}
          aria-label={t("Select %{title}", { title: group.display_title })}
        />
        <button
          type="button"
          id={`group-toggle-${domKey}`}
          onClick={onExpand}
          className="group/title flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-left"
        >
          <Icon
            name={expanded ? "chevron-down" : "chevron-right"}
            className="h-4 w-4 shrink-0 opacity-50 transition-opacity group-hover/title:opacity-100"
          />
          <span className="truncate text-sm font-semibold transition-colors group-hover/title:text-primary">
            {group.display_title}
          </span>
          <span className="badge badge-ghost badge-sm shrink-0 font-normal">
            {t.nt("%{count} file", "%{count} files", group.file_count)}
          </span>
        </button>
        <span className={`badge badge-sm shrink-0 font-medium ${bandBadgeClass(group.band)}`}>
          {bandBadgeLabel(t, group.band)}
        </span>
        {group.returned_count > 0 && (
          <span
            id={`group-returned-${domKey}`}
            className="badge badge-info badge-outline badge-sm shrink-0"
            title={t("Sent back from the duplicates page. Never imported automatically.")}
          >
            {t("Returned")}
          </span>
        )}
        {group.queued && (
          <span className="badge badge-info badge-sm shrink-0 gap-1">
            <span className="loading loading-spinner loading-xs" /> {t.pt("import band", "Queued")}
          </span>
        )}
      </div>

      <div className="flex flex-wrap items-center justify-between gap-3 pl-7 sm:pl-9">
        <div className="flex min-w-0 flex-wrap items-center gap-2 text-xs text-base-content/70">
          <span
            id={`group-suggestion-${domKey}`}
            className="max-w-md truncate font-medium text-base-content/90"
          >
            {suggestionLine(t, group)}
          </span>
          {disagreement && (
            <span className="badge badge-warning/20 badge-xs text-warning">{disagreement}</span>
          )}
          {errorLabel && (
            <span
              id={`group-queue-error-${domKey}`}
              className="badge badge-warning/20 badge-xs text-warning"
            >
              {errorLabel}
            </span>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <button
            id={`change-match-${domKey}`}
            type="button"
            onClick={onMatch}
            className="btn btn-outline btn-xs"
          >
            <Icon name="pencil-square" className="mr-1 h-3.5 w-3.5 opacity-70" />
            {group.band === "no_match" ? t("Identify") : t("Change match")}
          </button>
          {group.band === "no_match" && (
            <button
              id={`create-local-${domKey}`}
              type="button"
              onClick={onLocalShow}
              className="btn btn-outline btn-xs"
            >
              <Icon name="folder-plus" className="mr-1 h-3.5 w-3.5 opacity-70" />
              {t("Create show from folder")}
            </button>
          )}
        </div>
      </div>

      {expanded && active && (
        <div className="pt-1 pl-7 sm:pl-9">
          <GroupMembers
            libraryPathId={libraryPathId}
            anchorKey={group.anchor_key}
            mediaType={group.media_type}
            onFlash={onFlash}
            onChanged={onChanged}
          />
        </div>
      )}
    </div>
  );
}
