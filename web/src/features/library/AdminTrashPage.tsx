import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useEventPayload } from "../../app/events";
import { useT } from "../../i18n";
import { ApiFailure, check, type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import {
  AdminList,
  AdminPage,
  AdminRow,
  checkData,
  RowAction,
  RowActions,
  SegmentedControl,
} from "./adminChrome";
import { HeroIcon } from "./HeroIcon";
import { formatFileSize } from "./PosterCard";

type Translate = ReturnType<typeof useT>;
type TrashedFile = components["schemas"]["TrashedFile"];
type Audit = components["schemas"]["Audit"];
type SweepResult = components["schemas"]["SweepResult"];
type BulkResult = components["schemas"]["BulkResult"];

/** `null` is no filter; `"unknown"` is rows without a reason. */
type Reason = string | null;
/** Explicit ids, or every row matching the filter that was active when chosen. */
type Selection = { kind: "ids"; ids: Set<string> } | { kind: "all"; reason: Reason };

const trashKey = ["admin", "trash"] as const;
const DAY = 86_400_000;

/** `Components.reasons/0`: key, label, hint. */
function reasons(t: Translate): [string, string, string][] {
  return [
    ["upgraded", t.pt("trash reason", "Upgraded"), t("A better release replaced this file")],
    [
      "upgrade_rejected",
      t.pt("trash reason", "Rejected"),
      t("This release did not deliver the quality it claimed"),
    ],
    [
      "pruned",
      t.pt("trash reason", "Pruned"),
      t("A redundant copy, removed in favour of a keeper"),
    ],
    ["manual", t.pt("trash reason", "Manual"), t("Someone deleted this file by hand")],
    [
      "smart_space",
      t.pt("trash reason", "Smart Space"),
      t(
        "Removed by Smart Space after you watched it. Restoring keeps it from being cleaned up again; it does not re-monitor the episode",
      ),
    ],
    ["unknown", t.pt("trash reason", "Unknown"), t("Trashed before Mydia recorded a reason")],
  ];
}

const BADGES: Record<string, string> = {
  upgraded: "badge-success",
  upgrade_rejected: "badge-error",
  pruned: "badge-info",
  manual: "badge-neutral",
  smart_space: "badge-accent",
};

function reasonLabel(t: Translate, reason: string | null | undefined): string {
  return reasons(t).find(([r]) => r === reason)?.[1] ?? t.pt("trash reason", "Unknown");
}

function daysSince(iso: string | null | undefined): number | null {
  if (!iso) {
    return null;
  }
  return Math.floor((Date.now() - new Date(iso).getTime()) / DAY);
}

function relativeAge(t: Translate, iso: string | null | undefined): string {
  const n = daysSince(iso);
  if (n === null) {
    return t("at an unknown time");
  }
  if (n <= 0) {
    return t("today");
  }
  if (n === 1) {
    return t("yesterday");
  }
  return t.nt("%{count} day ago", "%{count} days ago", n, { count: n });
}

function purgeDue(t: Translate, iso: string | null | undefined, retention: number): string {
  const since = daysSince(iso);
  if (since === null) {
    return t("on an unknown date");
  }
  const n = retention - since;
  if (n <= 0) {
    return t("on the next cleanup run");
  }
  if (n === 1) {
    return t("tomorrow");
  }
  return t.nt("in %{count} day", "in %{count} days", n, { count: n });
}

function doneMessage(t: Translate, action: string, r: BulkResult): string {
  const parts: string[] = [];
  if (action === "restore") {
    parts.push(t.nt("Restored %{count} file.", "Restored %{count} files.", r.ok, { count: r.ok }));
    if (r.retained > 0) {
      parts.push(
        t.nt(
          "%{count} had an occupied library path, so the trashed copy was kept.",
          "%{count} had an occupied library path, so the trashed copy was kept.",
          r.retained,
          { count: r.retained },
        ),
      );
    }
    if (r.failed > 0) {
      parts.push(
        t.nt("%{count} could not be restored.", "%{count} could not be restored.", r.failed, {
          count: r.failed,
        }),
      );
    }
  } else {
    parts.push(
      t.nt("Deleted %{count} file permanently.", "Deleted %{count} files permanently.", r.ok, {
        count: r.ok,
      }),
    );
    if (r.failed > 0) {
      parts.push(
        t.nt("%{count} could not be deleted.", "%{count} could not be deleted.", r.failed, {
          count: r.failed,
        }),
      );
    }
  }
  return parts.join(" ");
}

function sweepMessage(t: Translate, r: SweepResult): string {
  const swept = t.nt(
    "Swept %{count} item, reclaiming %{size}.",
    "Swept %{count} items, reclaiming %{size}.",
    r.swept,
    {
      count: r.swept,
      size: formatFileSize(r.bytes),
    },
  );
  if (r.skipped === 0) {
    return swept;
  }
  return `${swept} ${t.nt(
    "Skipped %{count}, either too recently written to be safe or not removable.",
    "Skipped %{count}, either too recently written to be safe or not removable.",
    r.skipped,
    { count: r.skipped },
  )}`;
}

const reason = (e: unknown) => (e instanceof ApiFailure && e.message ? e.message : String(e));

/** `/admin/trash`: trashed files waiting to be purged (`AdminTrashLive`). */
export function AdminTrashPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [filter, setFilter] = useState<Reason>(null);
  const [page, setPage] = useState(0);
  const [selection, setSelection] = useState<Selection>({ kind: "ids", ids: new Set() });
  const [flash, setFlash] = useState<Flash | null>(null);
  const [confirmEmpty, setConfirmEmpty] = useState(false);
  const [audit, setAudit] = useState<Audit | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Trash")} · Mydia`;
  }, [t]);

  const trash = useQuery({
    queryKey: [...trashKey, filter, page],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/library/trash", {
        params: { query: { reason: filter ?? undefined, page } },
      });
      if (error || !data) {
        throw new Error("could not load the trash", { cause: error });
      }
      return data;
    },
    placeholderData: keepPreviousData,
  });
  const data = trash.data;
  const refresh = () => queryClient.invalidateQueries({ queryKey: trashKey });

  useEventPayload("library.trash_action_done", (payload) => {
    const p = payload as BulkResult & { action: string };
    setFlash({ kind: "info", text: doneMessage(t, p.action, p) });
    void refresh();
  });

  const clearSelection = () => setSelection({ kind: "ids", ids: new Set() });
  const selectedCount = selection.kind === "all" ? (data?.total_matching ?? 0) : selection.ids.size;
  const isSelected = (id: string) => selection.kind === "all" || selection.ids.has(id);
  const toggle = (id: string) =>
    setSelection((s) => {
      if (s.kind === "all") {
        return { kind: "ids", ids: new Set([id]) };
      }
      const ids = new Set(s.ids);
      if (ids.has(id)) {
        ids.delete(id);
      } else {
        ids.add(id);
      }
      return { kind: "ids", ids };
    });

  const label = (f: TrashedFile) => f.label;
  const idParam = (id: string) => ({ params: { path: { id } } });

  const restore = useMutation({
    mutationFn: async (f: TrashedFile) => {
      const { data, error, response } = await api.POST(
        "/api/v1/library/trash/{id}/restore",
        idParam(f.id),
      );
      return checkData(response.ok, data, error);
    },
    onSuccess: (r) => {
      setFlash(
        r.status === "restored"
          ? { kind: "info", text: t("Restored %{name}.", { name: r.label }) }
          : {
              kind: "info",
              text: t(
                'Restored %{name}, but its library path was already occupied, so the trashed copy was kept. Run "Scan trash directory" to find and remove it.',
                { name: r.label },
              ),
            },
      );
      void refresh();
    },
    onError: (e) => {
      const message = e instanceof ApiFailure ? e.message : "";
      setFlash({
        kind: "error",
        text:
          message === "That file is no longer in the trash."
            ? t("That file is no longer in the trash.")
            : t("Could not restore that file: %{reason}", { reason: reason(e) }),
      });
      void refresh();
    },
  });

  const purge = useMutation({
    mutationFn: async (f: TrashedFile) => {
      const { error, response } = await api.DELETE("/api/v1/library/trash/{id}", idParam(f.id));
      check(response.ok, error);
      return f;
    },
    onSuccess: (f) => {
      setFlash({ kind: "info", text: t("Deleted %{name} permanently.", { name: label(f) }) });
      void refresh();
    },
    onError: (e) => {
      const message = e instanceof ApiFailure ? e.message : "";
      setFlash({
        kind: "error",
        text:
          message === "That file is no longer in the trash."
            ? t("That file is no longer in the trash.")
            : t("Could not delete that file: %{reason}", { reason: reason(e) }),
      });
      void refresh();
    },
  });

  const empty = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/library/trash/empty");
      return checkData(response.ok, data, error).count;
    },
    onSuccess: (count) => {
      setConfirmEmpty(false);
      setPage(0);
      setFlash({
        kind: "info",
        text: t.nt(
          "Purged %{count} file from the trash.",
          "Purged %{count} files from the trash.",
          count,
          { count },
        ),
      });
      void refresh();
    },
  });

  const bulk = useMutation({
    mutationFn: async (action: "restore" | "purge") => {
      const sel =
        selection.kind === "all"
          ? { type: "all_matching" as const, reason: selection.reason }
          : { type: "ids" as const, ids: [...selection.ids] };
      const { error, response } = await api.POST("/api/v1/library/trash/bulk", {
        body: { action, selection: sel },
      });
      check(response.ok, error);
    },
    onSuccess: () => {
      clearSelection();
      setFlash({ kind: "info", text: t("Working through the selected files in the background.") });
    },
    onError: (e) =>
      setFlash({
        kind: "error",
        text: t("Could not start that: %{reason}", { reason: reason(e) }),
      }),
  });

  const scan = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/library/trash/audit");
      return checkData(response.ok, data, error);
    },
    onSuccess: setAudit,
    onError: (e) =>
      setFlash({
        kind: "error",
        text: t("Could not read the trash directory: %{reason}", { reason: reason(e) }),
      }),
  });

  const sweep = useMutation({
    mutationFn: async (shown: Audit) => {
      const { data, error, response } = await api.POST("/api/v1/library/trash/sweep", {
        body: shown,
      });
      return checkData(response.ok, data, error);
    },
    onMutate: () => setAudit(null),
    onSuccess: (r) => setFlash({ kind: "info", text: sweepMessage(t, r) }),
    onError: (e) =>
      setFlash({
        kind: "error",
        text: t("Could not sweep the trash directory: %{reason}", { reason: reason(e) }),
      }),
  });

  const changeFilter = (r: Reason) => {
    setFilter(r);
    setPage(0);
    clearSelection();
  };

  const counts = new Map((data?.counts ?? []).map((c) => [c.reason ?? "unknown", c.count]));
  const visibleReasons = reasons(t).filter(([r]) => (counts.get(r) ?? 0) > 0);
  const total = data?.total_matching ?? 0;
  const pageSize = data?.page_size ?? 50;
  const shownPage = data?.page ?? 0;
  const lastPage = total > 0 ? Math.floor((total - 1) / pageSize) : 0;
  const retention = data?.retention_days ?? 30;
  const auditTotal = audit ? audit.retained.length + audit.orphaned.length : 0;
  const auditBytes = audit
    ? [...audit.retained, ...audit.orphaned].reduce((a, e) => a + e.bytes, 0)
    : 0;

  const headerActions = (
    <div className="join">
      <button
        id="trash-scan"
        type="button"
        className="btn btn-sm btn-ghost join-item"
        disabled={scan.isPending}
        onClick={() => scan.mutate()}
      >
        <HeroIcon name="hero-magnifying-glass" className="h-4 w-4" /> {t("Scan directory")}
      </button>
      <button
        id="trash-empty"
        type="button"
        className="btn btn-sm btn-error join-item"
        disabled={!data || data.summary.count === 0}
        onClick={() => setConfirmEmpty(true)}
      >
        <HeroIcon name="hero-trash" className="h-4 w-4" /> {t("Empty trash")}
      </button>
    </div>
  );

  return (
    <AdminPage page="trash" count={data?.summary.count ?? null} actions={headerActions}>
      <div id="trash-content" className="space-y-4">
        <FlashBanner flash={flash} />
        {trash.isError && (
          <div role="alert" className="alert alert-error">
            <span>{t("An error occurred")}</span>
          </div>
        )}
        {data && (
          <p id="trash-summary" className="text-sm text-base-content/60">
            {t.nt(
              "%{count} file tracked, using %{size}.",
              "%{count} files tracked, using %{size}.",
              data.summary.count,
              {
                count: data.summary.count,
                size: formatFileSize(data.summary.bytes),
              },
            )}{" "}
            {t.nt(
              "Files are permanently deleted after %{count} day.",
              "Files are permanently deleted after %{count} days.",
              retention,
              { count: retention },
            )}
          </p>
        )}
        {scan.isPending && (
          <div className="alert">
            <span className="loading loading-spinner loading-sm" />
            {t("Reading the trash directory...")}
          </div>
        )}
        {sweep.isPending && (
          <div className="alert">
            <span className="loading loading-spinner loading-sm" />
            {t("Sweeping the trash directory...")}
          </div>
        )}
        {audit && auditTotal > 0 && (
          <div id="trash-audit" className="alert alert-warning">
            <HeroIcon name="hero-exclamation-triangle" className="h-5 w-5" />
            <div>
              <div className="font-medium">
                {t.nt(
                  "%{count} file in the trash directory that nothing will purge",
                  "%{count} files in the trash directory that nothing will purge",
                  auditTotal,
                  { count: auditTotal },
                )}
              </div>
              <div className="text-sm opacity-80">
                {t(
                  "%{retained} kept by a restore that found the library path occupied, %{orphaned} with no record behind them.",
                  { retained: audit.retained.length, orphaned: audit.orphaned.length },
                )}{" "}
                {t("Total %{size}.", { size: formatFileSize(auditBytes) })}
              </div>
            </div>
            <button
              id="trash-sweep"
              type="button"
              className="btn btn-sm"
              disabled={sweep.isPending}
              onClick={() => sweep.mutate(audit)}
            >
              {t("Sweep them")}
            </button>
          </div>
        )}

        <div className="overflow-x-auto">
          <SegmentedControl
            id="trash-reason-filter"
            label={t("Filter by reason")}
            value={filter ?? ""}
            onChange={(v) => changeFilter(v === "" ? null : v)}
            options={[
              { value: "", label: t.pt("selection", "All"), id: "trash-filter-all" },
              ...visibleReasons.map(([r, name]) => ({
                value: r,
                id: `trash-filter-${r}`,
                label: t("%{label} (%{count})", { label: name, count: counts.get(r) ?? 0 }),
              })),
            ]}
          />
        </div>

        {selectedCount > 0 && (
          <div
            id="trash-bulk-bar"
            className="flex flex-wrap items-center gap-3 rounded-lg bg-base-200 p-3"
          >
            <span className="font-medium">
              {t.nt("%{count} selected", "%{count} selected", selectedCount, {
                count: selectedCount,
              })}
            </span>
            <button
              id="trash-bulk-restore"
              type="button"
              className="btn btn-sm"
              onClick={() => bulk.mutate("restore")}
            >
              <HeroIcon name="hero-arrow-uturn-left" className="h-4 w-4" /> {t("Restore")}
            </button>
            <button
              id="trash-bulk-purge"
              type="button"
              className="btn btn-sm btn-error"
              onClick={() => {
                if (
                  window.confirm(
                    t("Permanently delete every selected file? This cannot be undone."),
                  )
                ) {
                  bulk.mutate("purge");
                }
              }}
            >
              <HeroIcon name="hero-x-mark" className="h-4 w-4" /> {t("Delete permanently")}
            </button>
            <button
              id="trash-clear-selection"
              type="button"
              className="btn btn-sm btn-ghost"
              onClick={clearSelection}
            >
              {t.pt("selection", "Clear")}
            </button>
            {selection.kind === "ids" && total > pageSize && (
              <button
                id="trash-select-all-matching"
                type="button"
                className="btn btn-sm btn-ghost"
                onClick={() => setSelection({ kind: "all", reason: filter })}
              >
                {t.nt("Select all %{count} matching", "Select all %{count} matching", total, {
                  count: total,
                })}
              </button>
            )}
          </div>
        )}

        <AdminList
          id="trash-list"
          items={data?.files ?? []}
          empty={t("Nothing in the trash.")}
          row={(f) => (
            <AdminRow
              key={f.id}
              id={`trash-row-${f.id}`}
              title={
                <>
                  <input
                    id={`trash-select-${f.id}`}
                    type="checkbox"
                    className="checkbox checkbox-sm"
                    checked={isSelected(f.id)}
                    onChange={() => toggle(f.id)}
                  />
                  {label(f)}
                </>
              }
              descriptor={t("%{size} · Trashed %{age} · Purges %{due}", {
                size: formatFileSize(f.size),
                age: relativeAge(t, f.trashed_at),
                due: purgeDue(t, f.trashed_at, retention),
              })}
              badges={
                <span
                  id={`trash-reason-${f.id}`}
                  className={`badge badge-sm ${BADGES[f.trashed_reason ?? ""] ?? "badge-ghost"}`}
                >
                  {reasonLabel(t, f.trashed_reason)}
                </span>
              }
              actions={
                <RowActions>
                  <RowAction
                    id={`trash-restore-${f.id}`}
                    icon="hero-arrow-uturn-left"
                    title={t("Restore")}
                    onClick={() => restore.mutate(f)}
                  />
                  <RowAction
                    id={`trash-purge-${f.id}`}
                    icon="hero-x-mark"
                    title={t("Delete permanently")}
                    destructive
                    onClick={() => {
                      if (
                        window.confirm(t("Permanently delete this file? This cannot be undone."))
                      ) {
                        purge.mutate(f);
                      }
                    }}
                  />
                </RowActions>
              }
            />
          )}
        />

        {total > pageSize && (
          <div id="trash-pagination" className="flex items-center justify-between gap-3">
            <span className="text-sm text-base-content/60">
              {t("Showing %{from}-%{to} of %{total}", {
                from: shownPage * pageSize + 1,
                to: Math.min((shownPage + 1) * pageSize, total),
                total,
              })}
            </span>
            <div className="join">
              <button
                id="trash-page-prev"
                type="button"
                className="btn btn-sm join-item"
                disabled={shownPage === 0}
                onClick={() => setPage(shownPage - 1)}
              >
                <HeroIcon name="hero-chevron-left" className="h-4 w-4" /> {t("Prev")}
              </button>
              <button
                id="trash-page-next"
                type="button"
                className="btn btn-sm join-item"
                disabled={shownPage >= lastPage}
                onClick={() => setPage(shownPage + 1)}
              >
                {t("Next")} <HeroIcon name="hero-chevron-right" className="h-4 w-4" />
              </button>
            </div>
          </div>
        )}
      </div>

      {confirmEmpty && data && (
        <Modal
          id="trash-empty-modal"
          icon="hero-trash"
          tone="error"
          title={t("Empty the trash?")}
          subtitle={t.nt(
            "%{count} file, reclaiming %{size}.",
            "%{count} files, reclaiming %{size}.",
            data.summary.count,
            {
              count: data.summary.count,
              size: formatFileSize(data.summary.bytes),
            },
          )}
          onClose={() => setConfirmEmpty(false)}
        >
          <p className="py-2">
            {t(
              "This purges everything in the trash now, including files trashed moments ago, rather than waiting out the retention period.",
            )}{" "}
            {t(
              "Rows trashed because their file had already vanished from disk only lose the row; nothing on your library path is touched.",
            )}
          </p>
          <div className="modal-action">
            <button
              id="trash-empty-cancel"
              type="button"
              className="btn btn-ghost"
              onClick={() => setConfirmEmpty(false)}
            >
              {t("Cancel")}
            </button>
            <button
              id="trash-empty-confirm"
              type="button"
              className="btn btn-error"
              disabled={empty.isPending}
              onClick={() => empty.mutate()}
            >
              {empty.isPending ? t("Emptying...") : t("Empty trash")}
            </button>
          </div>
        </Modal>
      )}
    </AdminPage>
  );
}
