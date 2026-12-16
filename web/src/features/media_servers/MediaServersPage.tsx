import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { registerEventInvalidations } from "../../app/events";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  type MediaServerConfigView,
  deleteConfig,
  healthMap,
  listAllSyncRuns,
  listConfigs,
  mediaServersKeys,
  syncNow,
  testConfig,
} from "./api";
import { LinksModal } from "./LinksModal";
import { ServerFormModal } from "./ServerFormModal";
import { SyncRunsModal } from "./SyncRunsModal";
import {
  formatDateTime,
  healthOf,
  healthStatusClass,
  healthStatusLabel,
  humanizeSkip,
  lastSyncedAt,
  runLabel,
  runStatusBadgeClass,
  serverTypeLabel,
  watchSyncEnabled,
} from "./presentation";

registerEventInvalidations("settings.config_reloaded", [
  ["media-servers", "configs"],
  ["media-servers", "health"],
]);
registerEventInvalidations("jobs.finished", [["media-servers", "runs"]]);

type Dialog =
  | { kind: "create" }
  | { kind: "edit"; server: MediaServerConfigView }
  | { kind: "delete"; server: MediaServerConfigView }
  | { kind: "links"; server: MediaServerConfigView }
  | { kind: "runs"; server: MediaServerConfigView };

function messageFor(err: unknown, fallback: string): string {
  return err instanceof ApiFailure && err.message ? err.message : fallback;
}

export function MediaServersPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [flash, setFlash] = useState<Flash | null>(null);
  const [dialog, setDialog] = useState<Dialog | null>(null);

  const configs = useQuery({
    queryKey: mediaServersKeys.configs,
    queryFn: listConfigs,
  });
  const health = useQuery({
    queryKey: mediaServersKeys.health,
    queryFn: healthMap,
  });
  const runs = useQuery({
    queryKey: mediaServersKeys.runs,
    queryFn: listAllSyncRuns,
  });

  useEffect(() => {
    document.title = `${t("Configuration - Media Servers")} · Mydia`;
  }, [t]);

  const refreshAll = () => {
    void queryClient.invalidateQueries({ queryKey: mediaServersKeys.configs });
    void queryClient.invalidateQueries({ queryKey: mediaServersKeys.health });
    void queryClient.invalidateQueries({ queryKey: mediaServersKeys.runs });
  };

  const testMutation = useMutation({
    mutationFn: (server: MediaServerConfigView) => testConfig(server.id),
    onSuccess: (result, server) => {
      if (result.status === "healthy") {
        setFlash({ kind: "info", text: t("Connection to %{name} successful!", { name: server.name }) });
      } else {
        setFlash({
          kind: "error",
          text: t("Connection failed: %{reason}", { reason: result.error ?? result.status }),
        });
      }
      void queryClient.invalidateQueries({ queryKey: mediaServersKeys.health });
    },
    onError: (err) => {
      setFlash({
        kind: "error",
        text: t("Connection failed: %{reason}", {
          reason: messageFor(err, t("That media server no longer exists")),
        }),
      });
    },
  });

  const syncMutation = useMutation({
    mutationFn: (server: MediaServerConfigView) => syncNow(server.id),
    onSuccess: (_result, server) => {
      setFlash({ kind: "info", text: t("Watched sync queued for %{name}", { name: server.name }) });
      void queryClient.invalidateQueries({ queryKey: mediaServersKeys.runs });
    },
    onError: (err, server) => {
      setFlash({
        kind: "error",
        text: messageFor(
          err,
          t("Failed to start watched sync for %{name}", { name: server.name }),
        ),
      });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (server: MediaServerConfigView) => deleteConfig(server.id),
    onSuccess: () => {
      setDialog(null);
      setFlash({ kind: "info", text: t("Media server deleted successfully") });
      refreshAll();
    },
    onError: (err) => {
      setFlash({ kind: "error", text: messageFor(err, t("An error occurred")) });
    },
  });

  const serverList = configs.data ?? [];
  const readOnlyEditReason = t(
    "Cannot edit runtime-configured media server. This server is configured via environment variables and is read-only in the UI.",
  );
  const readOnlyDeleteReason = t(
    "Cannot delete runtime-configured media server. This server is configured via environment variables and is read-only in the UI.",
  );
  const mappingReason = t("Account mapping needs a database-managed server");

  return (
    <div className="space-y-6">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div className="flex items-center gap-3">
          <h1 id="admin-page-title" className="text-3xl font-bold">
            {t("Media Servers")}
          </h1>
          {configs.data && <span className="badge badge-neutral">{serverList.length}</span>}
        </div>
        <div className="flex flex-wrap gap-2">
          <button type="button" className="btn btn-outline btn-sm" onClick={refreshAll}>
            <Icon name="arrow-path" className="h-4 w-4" />
            {t("Refresh")}
          </button>
          <button
            type="button"
            className="btn btn-primary btn-sm"
            onClick={() => setDialog({ kind: "create" })}
          >
            <Icon name="plus-circle" className="h-4 w-4" />
            {t("Add server")}
          </button>
        </div>
      </div>

      <FlashBanner flash={flash} />

      {configs.isPending && (
        <span className="loading loading-spinner" aria-label={t("Loading...")} />
      )}
      {configs.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {configs.isSuccess && serverList.length === 0 && (
        <div className="rounded-lg border border-base-300 bg-base-200 p-8 text-center">
          <h2 className="font-semibold">{t("No media servers connected")}</h2>
          <p className="mx-auto mt-2 max-w-2xl text-sm text-base-content/70">
            {t(
              "Connect a server, or add one from the Add server menu, and Mydia refreshes its library as soon as an import finishes, so new episodes show up without waiting for the server's next scheduled scan.",
            )}{" "}
            {t(
              "Both also sync watched status in both directions, mapped separately for each account on the server so nobody inherits anyone else's history.",
            )}
          </p>
          <button
            type="button"
            className="btn btn-primary btn-sm mt-4"
            onClick={() => setDialog({ kind: "create" })}
          >
            {t("Connect a server")}
          </button>
        </div>
      )}

      {serverList.length > 0 && (
        <section aria-label={t("Media Servers")} className="space-y-3">
          {serverList.map((server) => {
            const serverHealth = healthOf(health.data, server.id);
            const watched = watchSyncEnabled(server.connection_settings);
            const lastSync = lastSyncedAt(server.connection_settings);
            const lastRun = runs.data?.find(
              (run) => run.provider === server.type && run.provider_instance_id === server.id,
            );
            const readOnly = server.read_only;
            return (
              <article
                key={server.id}
                aria-label={server.name}
                className={`rounded-lg border border-base-300 bg-base-200 p-4 ${server.enabled ? "" : "opacity-60"}`}
              >
                <div className="flex flex-col gap-3 md:flex-row md:items-start md:justify-between">
                  <div className="min-w-0 space-y-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <Icon name="server" className="h-5 w-5 text-base-content/60" />
                      <h2 className="text-lg font-semibold">{server.name}</h2>
                      {readOnly && (
                        <span className="badge badge-outline badge-sm">{t("Read-only")}</span>
                      )}
                    </div>
                    <div className="font-mono text-sm text-base-content/70">
                      {server.url ?? "—"}
                    </div>
                    {serverHealth.error && (
                      <div className="break-words text-sm text-error/80">{serverHealth.error}</div>
                    )}
                    {watched && (
                      <div className="text-sm" data-test="watched-sync-enabled">
                        <span>{t("Watched sync enabled")}</span>
                        {lastSync && (
                          <span> &middot; {t("Last synced %{time}", { time: formatDateTime(lastSync) })}</span>
                        )}
                      </div>
                    )}
                    {lastRun && (
                      <div className="space-y-0.5" data-test="last-sync-run">
                        <span className={`badge badge-xs ${runStatusBadgeClass(lastRun.status)}`}>
                          {runLabel(t, lastRun)}
                        </span>
                        {lastRun.status === "skipped" && lastRun.skip_reason && (
                          <div className="text-xs text-warning">
                            {humanizeSkip(t, lastRun.skip_reason)}
                          </div>
                        )}
                        {lastRun.status === "error" && lastRun.error && (
                          <div className="break-words text-xs text-error/80">{lastRun.error}</div>
                        )}
                      </div>
                    )}
                    {readOnly && (
                      <div className="text-xs text-base-content/60" data-test="env-config-note">
                        {t("Configured via environment variables, read-only")}
                      </div>
                    )}
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5 md:justify-end">
                    <span className="badge badge-outline badge-sm">
                      {serverTypeLabel(server.type)}
                    </span>
                    <span
                      className={`badge badge-outline badge-sm ${server.enabled ? "badge-success" : "badge-ghost"}`}
                    >
                      {server.enabled
                        ? t.pt("server status", "Active")
                        : t.pt("server status", "Inactive")}
                    </span>
                    <span
                      className={`badge badge-outline badge-sm ${healthStatusClass(serverHealth.status)}`}
                    >
                      {healthStatusLabel(t, serverHealth.status)}
                    </span>
                    {serverHealth.checked_at && (
                      <span className="text-xs text-base-content/50">
                        {t("Checked %{time}", { time: formatDateTime(serverHealth.checked_at) })}
                      </span>
                    )}
                    <div className="flex w-full flex-wrap items-center gap-1 md:w-auto md:justify-end">
                      {watched && server.type === "jellyfin" && (
                        <>
                          <button
                            type="button"
                            className="btn btn-ghost btn-sm"
                            aria-label={t("Accounts")}
                            title={readOnly ? mappingReason : t("Accounts")}
                            disabled={readOnly}
                            onClick={() => setDialog({ kind: "links", server })}
                          >
                            <Icon name="user" className="h-4 w-4" />
                            {t("Accounts")}
                          </button>
                          <button
                            type="button"
                            className="btn btn-ghost btn-sm"
                            aria-label={t("Sync now")}
                            title={t("Sync now")}
                            disabled={syncMutation.isPending}
                            onClick={() => syncMutation.mutate(server)}
                          >
                            <Icon name="arrow-path" className="h-4 w-4" />
                            {t("Sync now")}
                          </button>
                        </>
                      )}
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        aria-label={t("Sync runs")}
                        title={t("Sync runs")}
                        onClick={() => setDialog({ kind: "runs", server })}
                      >
                        {t("Sync runs")}
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        aria-label={t("Test")}
                        title={t("Test")}
                        disabled={testMutation.isPending}
                        onClick={() => testMutation.mutate(server)}
                      >
                        <Icon name="check-circle" className="h-4 w-4" />
                        {t("Test")}
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        aria-label={t("Edit")}
                        title={readOnly ? readOnlyEditReason : t("Edit")}
                        disabled={readOnly}
                        onClick={() => setDialog({ kind: "edit", server })}
                      >
                        <Icon name="pencil-square" className="h-4 w-4" />
                        {t("Edit")}
                      </button>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm text-error"
                        aria-label={t("Delete")}
                        title={readOnly ? readOnlyDeleteReason : t("Delete")}
                        disabled={readOnly}
                        onClick={() => setDialog({ kind: "delete", server })}
                      >
                        <Icon name="trash" className="h-4 w-4" />
                        {t("Delete")}
                      </button>
                    </div>
                  </div>
                </div>
              </article>
            );
          })}
        </section>
      )}

      {dialog?.kind === "create" && (
        <ServerFormModal
          server={null}
          onClose={() => setDialog(null)}
          onSaved={() => {
            setDialog(null);
            setFlash({ kind: "info", text: t("Media server saved successfully") });
            refreshAll();
          }}
        />
      )}
      {dialog?.kind === "edit" && (
        <ServerFormModal
          server={dialog.server}
          onClose={() => setDialog(null)}
          onSaved={() => {
            setDialog(null);
            setFlash({ kind: "info", text: t("Media server saved successfully") });
            refreshAll();
          }}
        />
      )}
      {dialog?.kind === "delete" && (
        <Modal id="delete-media-server-modal" title={t("Delete media server?")} onClose={() => setDialog(null)}>
          <p className="text-sm">{t("Are you sure you want to delete this media server?")}</p>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setDialog(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={deleteMutation.isPending}
              onClick={() => deleteMutation.mutate(dialog.server)}
            >
              {t("Delete")}
            </button>
          </div>
        </Modal>
      )}
      {dialog?.kind === "links" && (
        <LinksModal
          server={dialog.server}
          onClose={() => {
            setDialog(null);
            refreshAll();
          }}
          onSaved={(updated) => {
            setDialog({ kind: "links", server: updated });
          }}
        />
      )}
      {dialog?.kind === "runs" && (
        <SyncRunsModal server={dialog.server} onClose={() => setDialog(null)} />
      )}
    </div>
  );
}
