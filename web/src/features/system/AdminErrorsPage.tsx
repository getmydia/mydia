import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { getLocale, useT } from "../../i18n";
import { check, type Flash, FlashBanner, Modal } from "../accounts/adminUi";

type ErrorRow = components["schemas"]["ErrorSummary"];
type ErrorDetail = components["schemas"]["ErrorDetailView"];
type ActionKind = "resolve" | "unresolve" | "mute" | "unmute" | "delete";

const fmt = (iso: string) => {
  try {
    return new Intl.DateTimeFormat(getLocale().replace("_", "-"), {
      dateStyle: "medium",
      timeStyle: "medium",
    }).format(new Date(iso));
  } catch {
    return iso;
  }
};

export function AdminErrorsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [status, setStatus] = useState("unresolved");
  const [search, setSearch] = useState("");
  const [flash, setFlash] = useState<Flash | null>(null);
  const [detail, setDetail] = useState<ErrorRow | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<ErrorRow | null>(null);

  useEffect(() => {
    document.title = `${t("Error Tracker")} · Mydia`;
  }, [t]);

  const list = useQuery({
    queryKey: ["system", "errors", status, search],
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/system/errors", {
        params: {
          query: {
            status: status === "all" ? undefined : status,
            search: search.trim() || undefined,
            limit: 50,
            offset: 0,
          },
        },
      });
      check(response.ok && !!data, error);
      return data;
    },
  });

  const refresh = () => queryClient.invalidateQueries({ queryKey: ["system", "errors"] });

  const act = useMutation({
    mutationFn: async ({ row, kind }: { row: ErrorRow; kind: ActionKind }) => {
      if (kind === "delete") {
        const { response } = await api.DELETE("/api/v1/system/errors/{id}", {
          params: { path: { id: row.id } },
        });
        if (!response.ok) {
          throw new Error("delete failed");
        }
        return;
      }
      if (kind === "resolve") {
        const { error, response } = await api.POST("/api/v1/system/errors/{id}/resolve", {
          params: { path: { id: row.id } },
        });
        check(response.ok, error);
      } else if (kind === "unresolve") {
        const { error, response } = await api.POST("/api/v1/system/errors/{id}/unresolve", {
          params: { path: { id: row.id } },
        });
        check(response.ok, error);
      } else if (kind === "mute") {
        const { error, response } = await api.POST("/api/v1/system/errors/{id}/mute", {
          params: { path: { id: row.id } },
        });
        check(response.ok, error);
      } else {
        const { error, response } = await api.POST("/api/v1/system/errors/{id}/unmute", {
          params: { path: { id: row.id } },
        });
        check(response.ok, error);
      }
    },
    onSuccess: (_, { kind }) => {
      const text =
        kind === "delete"
          ? t("Error deleted.")
          : kind === "resolve"
            ? t("Error resolved.")
            : kind === "unresolve"
              ? t("Error unresolved.")
              : kind === "mute"
                ? t("Error muted.")
                : t("Error unmuted.");
      setFlash({ kind: "info", text });
      setDetail(null);
      setConfirmDelete(null);
      void refresh();
    },
    onError: () => {
      setFlash({ kind: "error", text: t("An error occurred") });
      void refresh();
    },
  });

  const rows = list.data?.items ?? [];
  const total = list.data?.total ?? 0;

  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <h1 id="admin-page-title" className="text-3xl font-bold">
          {t("Error Tracker")}
        </h1>
      </div>
      <FlashBanner flash={flash} />

      <div className="flex flex-col gap-2 sm:flex-row">
        <input
          className="input input-bordered w-full flex-1"
          aria-label={t("Search errors")}
          placeholder={t("Search by kind or message...")}
          value={search}
          onChange={(e) => setSearch(e.target.value)}
        />
        <select
          className="select select-bordered"
          aria-label={t("Status")}
          value={status}
          onChange={(e) => setStatus(e.target.value)}
        >
          <option value="unresolved">{t("Unresolved")}</option>
          <option value="resolved">{t("Resolved")}</option>
          <option value="all">{t("All")}</option>
        </select>
      </div>

      {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
      {list.isPending && <span className="loading loading-spinner" aria-label={t("Loading...")} />}
      {list.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {list.data && (
        <section
          aria-label={t("Tracked errors")}
          className="overflow-x-auto rounded-box bg-base-100 shadow-sm"
        >
          <table className="table table-sm">
            <thead>
              <tr>
                <th>{t("Kind")}</th>
                <th>{t("Message")}</th>
                <th>{t("Occurrences")}</th>
                <th>{t("Last Occurrence")}</th>
                <th>{t("Status")}</th>
                <th className="text-right">
                  {t("Actions")} <span className="badge badge-ghost badge-sm">{total}</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {rows.length === 0 && (
                <tr>
                  <td colSpan={6}>{t("No tracked errors")}</td>
                </tr>
              )}
              {rows.map((row) => (
                <tr key={row.id} id={`error-${row.id}`}>
                  <td className="font-mono text-xs">{row.kind}</td>
                  <td className="max-w-md">
                    <div className="truncate" title={row.reason}>
                      {row.reason}
                    </div>
                  </td>
                  <td>{row.occurrences_count}</td>
                  <td className="text-xs">{fmt(row.last_occurrence_at)}</td>
                  <td>
                    <span
                      className={`badge badge-sm ${row.status === "resolved" ? "badge-success" : "badge-error"}`}
                    >
                      {row.status === "resolved" ? t("Resolved") : t("Unresolved")}
                    </span>
                    {row.muted && (
                      <span className="badge badge-warning badge-sm ml-1">{t("Muted")}</span>
                    )}
                  </td>
                  <td>
                    <div className="join flex justify-end">
                      <button
                        type="button"
                        className="btn btn-ghost btn-xs join-item"
                        onClick={() => setDetail(row)}
                      >
                        {t("Details")}
                      </button>
                      {row.status === "resolved" ? (
                        <button
                          type="button"
                          className="btn btn-ghost btn-xs join-item"
                          disabled={act.isPending}
                          onClick={() => act.mutate({ row, kind: "unresolve" })}
                        >
                          {t("Unresolve")}
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="btn btn-ghost btn-xs join-item"
                          disabled={act.isPending}
                          onClick={() => act.mutate({ row, kind: "resolve" })}
                        >
                          {t("Resolve")}
                        </button>
                      )}
                      {row.muted ? (
                        <button
                          type="button"
                          className="btn btn-ghost btn-xs join-item"
                          disabled={act.isPending}
                          onClick={() => act.mutate({ row, kind: "unmute" })}
                        >
                          {t("Unmute")}
                        </button>
                      ) : (
                        <button
                          type="button"
                          className="btn btn-ghost btn-xs join-item"
                          disabled={act.isPending}
                          onClick={() => act.mutate({ row, kind: "mute" })}
                        >
                          {t("Mute")}
                        </button>
                      )}
                      <button
                        type="button"
                        className="btn btn-ghost btn-xs text-error join-item"
                        disabled={act.isPending}
                        onClick={() => setConfirmDelete(row)}
                      >
                        {t("Delete")}
                      </button>
                    </div>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </section>
      )}

      {detail && (
        <ErrorDetailModal
          row={detail}
          busy={act.isPending}
          onClose={() => setDetail(null)}
          onAction={(kind) => act.mutate({ row: detail, kind })}
        />
      )}

      {confirmDelete && (
        <Modal id="delete-error" title={t("Delete Error")} onClose={() => setConfirmDelete(null)}>
          <p className="mb-4">{t("Delete this tracked error and all its occurrences?")}</p>
          <div className="modal-action">
            <button type="button" className="btn" onClick={() => setConfirmDelete(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={act.isPending}
              onClick={() => act.mutate({ row: confirmDelete, kind: "delete" })}
            >
              {t("Delete")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}

function ErrorDetailModal({
  row,
  busy,
  onClose,
  onAction,
}: {
  row: ErrorRow;
  busy: boolean;
  onClose: () => void;
  onAction: (kind: ActionKind) => void;
}) {
  const t = useT();
  const detail = useQuery({
    queryKey: ["system", "errors", "detail", row.id] as const,
    queryFn: async (): Promise<ErrorDetail> => {
      const { data, error, response } = await api.GET("/api/v1/system/errors/{id}", {
        params: { path: { id: row.id }, query: { limit: 20, offset: 0 } },
      });
      check(response.ok && !!data, error);
      return data;
    },
    retry: false,
  });
  const error = detail.data?.error ?? row;
  const occurrences = detail.data?.occurrences ?? [];

  return (
    <Modal id="error-detail" title={t("Error Details")} subtitle={error.kind} onClose={onClose}>
      <div className="space-y-4">
        <div>
          <div className="text-sm text-base-content/60">{t("Message")}</div>
          <pre className="mt-1 whitespace-pre-wrap break-all rounded bg-base-300 p-3 text-xs">
            {error.reason}
          </pre>
        </div>
        <div className="text-sm">
          <span className="text-base-content/60">{t("Source")}: </span>
          <span className="font-mono text-xs">
            {error.source_function} ({error.source_line})
          </span>
        </div>
        <div>
          <div className="mb-2 text-sm font-semibold text-base-content/60">
            {t("Occurrences")} ({detail.data?.occurrences_total ?? error.occurrences_count})
          </div>
          {detail.isPending && (
            // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
            <span className="loading loading-spinner loading-sm" aria-label={t("Loading...")} />
          )}
          {occurrences.length === 0 && !detail.isPending && (
            <p className="text-sm text-base-content/60">{t("No occurrences recorded")}</p>
          )}
          <div className="max-h-64 space-y-2 overflow-y-auto">
            {occurrences.map((occ) => (
              <div key={occ.id} className="rounded-box bg-base-200 p-3 text-xs">
                <div className="mb-1 font-mono text-base-content/60">{fmt(occ.inserted_at)}</div>
                <div className="whitespace-pre-wrap break-words">{occ.reason}</div>
                <pre className="mt-1 max-h-32 overflow-auto whitespace-pre-wrap break-all text-base-content/70">
                  {JSON.stringify(occ.context, null, 2)}
                </pre>
              </div>
            ))}
          </div>
        </div>
        <div className="modal-action flex-wrap">
          {error.status === "resolved" ? (
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy}
              onClick={() => onAction("unresolve")}
            >
              {t("Unresolve")}
            </button>
          ) : (
            <button
              type="button"
              className="btn btn-success btn-sm"
              disabled={busy}
              onClick={() => onAction("resolve")}
            >
              {t("Resolve")}
            </button>
          )}
          {error.muted ? (
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy}
              onClick={() => onAction("unmute")}
            >
              {t("Unmute")}
            </button>
          ) : (
            <button
              type="button"
              className="btn btn-warning btn-sm"
              disabled={busy}
              onClick={() => onAction("mute")}
            >
              {t("Mute")}
            </button>
          )}
          <button type="button" className="btn" onClick={onClose}>
            {t("Close")}
          </button>
        </div>
      </div>
    </Modal>
  );
}
