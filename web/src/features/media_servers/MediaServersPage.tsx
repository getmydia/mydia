import { useMutation, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { registerEventInvalidations } from "../../app/events";
import { formatDisplay, useTimeDisplay } from "../../app/timeDisplay";
import { showFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { errorText } from "../accounts/adminUi";
import { listMediaServers, type PluginSetupStep, pluginsKeys } from "../plugins/api";
import { PluginSetupModal } from "../plugins/PluginSetupModal";
import { AdminPage } from "../small_admin/AdminPage";
import { Hero, type HeroName } from "../small_admin/Hero";
import {
  AdminList,
  AdminRow,
  EnvLockBadge,
  RowAction,
  RowActions,
  useEnvReadOnlyReason,
} from "../small_admin/kit";
import {
  deleteConfig,
  healthMap,
  listAllSyncRuns,
  listConfigs,
  listLinks,
  type MediaServerConfigView,
  mediaServersKeys,
  syncNow,
  testConfig,
} from "./api";
import { LinksModal } from "./LinksModal";
import { PlexDeprecationBanner, PluginServersSection } from "./PluginServers";
import {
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
import { ServerFormModal } from "./ServerFormModal";

registerEventInvalidations("settings.config_reloaded", [
  ["media-servers", "configs"],
  ["media-servers", "health"],
]);
registerEventInvalidations("jobs.finished", [["media-servers", "runs"]]);

function healthIcon(status: string): HeroName {
  switch (status) {
    case "healthy":
      return "check-circle";
    case "unhealthy":
      return "x-circle";
    case "disabled":
      return "pause-circle";
    default:
      return "question-mark-circle";
  }
}

type Dialog =
  | { kind: "create" }
  | { kind: "edit"; server: MediaServerConfigView }
  | { kind: "links"; server: MediaServerConfigView }
  | { kind: "setup"; slug: string; instanceId: string | null; step: PluginSetupStep };

export function MediaServersPage() {
  const t = useT();
  const queryClient = useQueryClient();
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
  const plugins = useQuery({
    queryKey: pluginsKeys.mediaServers,
    queryFn: listMediaServers,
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
        showFlash({
          kind: "info",
          text: t("Connection to %{name} successful!", { name: server.name }),
        });
      } else {
        showFlash({
          kind: "error",
          text: t("Connection failed: %{reason}", {
            reason: serverText(result.error ?? result.status),
          }),
        });
      }
      void queryClient.invalidateQueries({ queryKey: mediaServersKeys.health });
    },
    onError: (err) => {
      showFlash({
        kind: "error",
        text: t("Connection failed: %{reason}", {
          reason: errorText(err, t("That media server no longer exists")),
        }),
      });
    },
  });

  const syncMutation = useMutation({
    mutationFn: (server: MediaServerConfigView) => syncNow(server.id),
    onSuccess: (_result, server) => {
      showFlash({
        kind: "info",
        text: t("Watched sync queued for %{name}", { name: server.name }),
      });
      void queryClient.invalidateQueries({ queryKey: mediaServersKeys.runs });
    },
    onError: (err, server) => {
      showFlash({
        kind: "error",
        text: errorText(err, t("Failed to start watched sync for %{name}", { name: server.name })),
      });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (server: MediaServerConfigView) => deleteConfig(server.id),
    onSuccess: () => {
      showFlash({ kind: "info", text: t("Media server deleted successfully") });
      refreshAll();
    },
    onError: (err) => {
      showFlash({ kind: "error", text: errorText(err, t("An error occurred")) });
    },
  });

  const serverList = configs.data ?? [];
  const pluginInstances = plugins.data?.instances ?? [];
  const display = useTimeDisplay();
  const envReason = useEnvReadOnlyReason();
  const linkQueries = useQueries({
    queries: serverList.map((server) => ({
      queryKey: mediaServersKeys.links(server.id),
      queryFn: () => listLinks(server.id),
      enabled: !server.read_only,
    })),
  });
  const linkCounts = new Map(
    serverList.map((server, i) => [server.id, linkQueries[i]?.data?.length ?? 0]),
  );
  const confirmDelete = (server: MediaServerConfigView) => {
    if (window.confirm(t("Are you sure you want to delete this media server?"))) {
      deleteMutation.mutate(server);
    }
  };

  return (
    <AdminPage
      page="media_servers"
      count={serverList.length + pluginInstances.length}
      actions={
        <div id="add-server-menu" className="dropdown dropdown-end w-full sm:w-auto">
          {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
          <div tabIndex={0} role="button" className="btn btn-sm btn-primary">
            <Hero name="plus" className="w-4 h-4" /> {t("Add server")}
          </div>
          <ul
            // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors Elixir markup (UI parity)
            tabIndex={0}
            className="dropdown-content menu bg-base-100 rounded-box z-10 w-56 p-2 shadow border border-base-300"
          >
            {plugins.data?.plugins.map((plugin) => (
              <li key={plugin.slug}>
                <button
                  id={`add-server-plugin-${plugin.slug}`}
                  type="button"
                  onClick={() => {
                    (document.activeElement as HTMLElement | null)?.blur();
                    setDialog({
                      kind: "setup",
                      slug: plugin.slug,
                      instanceId: null,
                      step: "start",
                    });
                  }}
                >
                  {plugin.name}
                </button>
              </li>
            ))}
            <li>
              <button
                id="new-media-server"
                type="button"
                onClick={() => {
                  (document.activeElement as HTMLElement | null)?.blur();
                  setDialog({ kind: "create" });
                }}
              >
                Jellyfin
              </button>
            </li>
          </ul>
        </div>
      }
    >
      <PlexDeprecationBanner names={plugins.data?.legacy_declarations ?? []} />

      {(configs.isPending || plugins.isPending) && (
        // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
        <span className="loading loading-spinner" aria-label={t("Loading...")} />
      )}
      {(configs.isError || plugins.isError) && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {/* The empty state waits for the plugins: with a plugin server there is none. */}
      {configs.isSuccess && (serverList.length > 0 || plugins.data?.instances.length === 0) && (
        <AdminList
          id="media-servers"
          items={serverList}
          empty={
            <>
              <span className="block font-semibold">{t("No media servers connected")}</span>
              <span className="block mt-1">
                {t(
                  "Connect a server, or add one from the Add server menu, and Mydia refreshes its library as soon as an import finishes, so new episodes show up without waiting for the server's next scheduled scan.",
                )}{" "}
                {t(
                  "Both also sync watched status in both directions, mapped separately for each account on the server so nobody inherits anyone else's history.",
                )}
              </span>
              <button
                id="media-servers-empty-cta"
                type="button"
                className="btn btn-sm btn-primary mt-3"
                onClick={() => setDialog({ kind: "create" })}
              >
                <Hero name="plus" className="w-4 h-4" /> {t("Connect a server")}
              </button>
              {plugins.data?.plugins.some((plugin) => plugin.slug === "plex") && (
                <button
                  id="media-servers-empty-plex"
                  type="button"
                  className="btn btn-sm mt-3 ml-2"
                  onClick={() =>
                    setDialog({ kind: "setup", slug: "plex", instanceId: null, step: "start" })
                  }
                >
                  {t("Connect Plex")}
                </button>
              )}
            </>
          }
          row={(server) => {
            const serverHealth = healthOf(health.data, server.id);
            const watched = watchSyncEnabled(server.connection_settings);
            const lastSync = lastSyncedAt(server.connection_settings);
            const lastRun = runs.data?.find(
              (run) => run.provider === server.type && run.provider_instance_id === server.id,
            );
            const readOnly = server.read_only;
            const linkCount = linkCounts.get(server.id) ?? 0;
            return (
              <AdminRow
                key={server.id}
                id={`media-server-${server.id}`}
                className={!server.enabled && "opacity-60"}
                title={
                  <>
                    <Hero
                      name={server.type === "jellyfin" ? "tv" : "server"}
                      className="w-5 h-5 text-base-content/60"
                    />
                    {server.name}
                    {readOnly && <EnvLockBadge />}
                  </>
                }
                descriptor={<span className="font-mono">{server.url}</span>}
                details={
                  <>
                    {serverHealth.error && (
                      <div
                        data-test="health-error"
                        title={serverText(serverHealth.error)}
                        className="text-error/80 break-words"
                      >
                        {serverText(serverHealth.error)}
                      </div>
                    )}
                    {watched && (
                      <div data-test="watched-sync-enabled">
                        {t("Watched sync enabled")}
                        {lastSync && <> &middot; {t("Last synced %{time}", { time: lastSync })}</>}
                      </div>
                    )}
                    {lastRun && (
                      <div data-test="last-sync-run" className="space-y-0.5">
                        <span className={`badge badge-xs ${runStatusBadgeClass(lastRun.status)}`}>
                          {runLabel(t, lastRun)}
                        </span>
                        {lastRun.status === "skipped" && (
                          <div id={`sync-skip-${server.id}`} className="text-warning">
                            {lastRun.skip_reason && humanizeSkip(t, lastRun.skip_reason)}
                          </div>
                        )}
                        {lastRun.status === "error" && lastRun.error && (
                          <div id={`sync-error-${server.id}`} className="text-error/80 break-words">
                            {serverText(lastRun.error)}
                          </div>
                        )}
                      </div>
                    )}
                    {readOnly && (
                      <div data-test="env-config-note">
                        {t("Configured via environment variables, read-only")}
                      </div>
                    )}
                  </>
                }
                badges={
                  <>
                    <span className="badge badge-sm badge-outline">
                      {serverTypeLabel(server.type)}
                    </span>
                    <span
                      className={`badge badge-sm badge-outline ${server.enabled ? "badge-success" : "badge-ghost"}`}
                    >
                      {server.enabled
                        ? t.pt("server status", "Active")
                        : t.pt("server status", "Inactive")}
                    </span>
                    <span
                      role="img"
                      aria-label={healthStatusLabel(t, serverHealth.status)}
                      className={`badge badge-sm badge-outline gap-1 ${healthStatusClass(serverHealth.status)}`}
                    >
                      <Hero name={healthIcon(serverHealth.status)} className="w-3 h-3" />
                      {healthStatusLabel(t, serverHealth.status)}
                    </span>
                    {linkCount > 0 && (
                      <span className="badge badge-sm badge-outline">
                        {t.nt("%{count} account", "%{count} accounts", linkCount)}
                      </span>
                    )}
                    {serverHealth.checked_at && (
                      <span className="text-xs text-base-content/50">
                        {t("Checked %{time}", {
                          time: formatDisplay(serverHealth.checked_at, "time", display),
                        })}
                      </span>
                    )}
                  </>
                }
                actions={
                  <RowActions>
                    {watched && server.type === "jellyfin" && (
                      <>
                        <RowAction
                          icon="user-group"
                          title={
                            linkCount > 0
                              ? t("Accounts (%{count})", { count: linkCount })
                              : t("Accounts")
                          }
                          data-test="map-accounts"
                          disabled={readOnly}
                          disabledReason={
                            readOnly && t("Account mapping needs a database-managed server")
                          }
                          onClick={() => setDialog({ kind: "links", server })}
                        />
                        <RowAction
                          icon="arrow-path"
                          title={t("Sync now")}
                          disabled={syncMutation.isPending}
                          onClick={() => syncMutation.mutate(server)}
                        />
                      </>
                    )}
                    <RowAction
                      icon="signal"
                      title={t.pt("plugin instance", "Test")}
                      disabled={testMutation.isPending}
                      onClick={() => testMutation.mutate(server)}
                    />
                    <RowAction
                      icon="pencil"
                      title={t("Edit")}
                      disabled={readOnly}
                      disabledReason={readOnly && envReason}
                      onClick={() => setDialog({ kind: "edit", server })}
                    />
                    <RowAction
                      icon="trash"
                      title={t("Delete")}
                      destructive
                      disabled={readOnly}
                      disabledReason={readOnly && envReason}
                      onClick={() => confirmDelete(server)}
                    />
                  </RowActions>
                }
              />
            );
          }}
        />
      )}

      {pluginInstances.length > 0 && (
        <PluginServersSection
          instances={pluginInstances}
          onFlash={showFlash}
          onSetup={(instance, step) =>
            setDialog({
              kind: "setup",
              slug: instance.plugin_slug,
              instanceId: instance.id,
              step,
            })
          }
        />
      )}

      {dialog?.kind === "setup" && (
        <PluginSetupModal
          slug={dialog.slug}
          instanceId={dialog.instanceId}
          step={dialog.step}
          onClose={(status) => {
            setDialog(null);
            if (status === "done") {
              showFlash({ kind: "info", text: t("Server saved") });
            }
            void queryClient.invalidateQueries({ queryKey: pluginsKeys.mediaServers });
          }}
        />
      )}
      {dialog?.kind === "create" && (
        <ServerFormModal
          server={null}
          onClose={() => setDialog(null)}
          onSaved={() => {
            setDialog(null);
            showFlash({ kind: "info", text: t("Media server saved successfully") });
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
            showFlash({ kind: "info", text: t("Media server saved successfully") });
            refreshAll();
          }}
        />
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
    </AdminPage>
  );
}
