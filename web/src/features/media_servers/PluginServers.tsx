import { useMutation, useQueryClient } from "@tanstack/react-query";
import { registerEventInvalidations } from "../../app/events";
import { formatDisplay, useTimeDisplay } from "../../app/timeDisplay";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { errorText } from "../accounts/adminUi";
import {
  checkInstance,
  deleteInstance,
  type PluginEndpoint,
  type PluginMediaServer,
  type PluginSetupStep,
  pluginErrorCode,
  pluginsKeys,
  removeInstanceEndpoint,
  setInstanceEnabled,
  syncInstance,
} from "../plugins/api";
import { Hero } from "../small_admin/Hero";
import {
  AdminList,
  AdminRow,
  AdminSection,
  EnvLockBadge,
  RowAction,
  RowActions,
  useEnvReadOnlyReason,
} from "../small_admin/kit";
import type { SyncRunView } from "./api";
import { runStatusBadgeClass } from "./presentation";

registerEventInvalidations("settings.config_reloaded", [[...pluginsKeys.mediaServers]]);
registerEventInvalidations("jobs.finished", [[...pluginsKeys.mediaServers]]);

type T = ReturnType<typeof useT>;

function healthLabel(t: T, status: string): string {
  switch (status) {
    case "ok":
      return t("Healthy");
    case "degraded":
      return t("Degraded");
    case "unauthorized":
      return t("Sign-in expired");
    case "unreachable":
      return t("Unreachable");
    case "disabled":
      return t.pt("plugin instance", "Disabled");
    case "unsupported":
      return t("No health check");
    default:
      return t("Unknown");
  }
}

function healthBadgeClass(status: string): string {
  switch (status) {
    case "ok":
      return "badge-success";
    case "degraded":
      return "badge-warning";
    case "unauthorized":
    case "unreachable":
      return "badge-error";
    default:
      return "badge-ghost";
  }
}

function runLabel(t: T, run: SyncRunView): string {
  const counts = (run.counts ?? null) as Record<string, unknown> | null;
  const count = (key: string) => (typeof counts?.[key] === "number" ? counts[key] : 0);
  switch (run.status) {
    case "ok":
      return counts
        ? t("Synced: pulled %{pulled}, pushed %{pushed}", {
            pulled: count("pulled"),
            pushed: count("pushed"),
          })
        : t("Ran");
    case "partial":
      return count("errors") > 0
        ? t.nt("Partly synced: %{count} error", "Partly synced: %{count} errors", count("errors"))
        : t("Partly synced");
    case "skipped":
      return t("Skipped");
    case "error":
      return t("Failed");
    default:
      return t("Ran");
  }
}

function linkBadgeClass(status: string): string {
  switch (status) {
    case "active":
      return "badge-success badge-outline";
    case "error":
      return "badge-error";
    default:
      return "badge-ghost";
  }
}

/** The warning about Plex servers declared the way that will stop being read. */
export function PlexDeprecationBanner({ names }: { names: readonly string[] }) {
  const t = useT();
  if (names.length === 0) {
    return null;
  }
  return (
    <div id="plex-deprecation-banner" className="alert alert-warning">
      <Hero name="exclamation-triangle" className="w-5 h-5" />
      <div className="text-sm space-y-1">
        <p className="font-medium">{t("Plex is now configured as a plugin.")}</p>
        <p>
          {t(
            "These servers still work, but they are declared through %{env} or %{yaml}, which will stop being read for Plex in a future release:",
            { env: "MEDIA_SERVER_<N>_*", yaml: "media_servers:" },
          )}
        </p>
        <ul className="list-disc ml-5">
          {names.map((name) => (
            <li key={name}>{name}</li>
          ))}
        </ul>
        <p>
          {t(
            "Rename them to %{name}, %{url} and %{token}, or move them to a %{section} entry with %{plugin}.",
            {
              name: "PLUGIN_PLEX_<N>_NAME",
              url: "PLUGIN_PLEX_<N>_URL",
              token: "PLUGIN_PLEX_<N>_TOKEN",
              section: "plugin_instances:",
              plugin: "plugin: plex",
            },
          )}
        </p>
      </div>
    </div>
  );
}

/** One row per instance of a media server plugin, whichever plugin it is. */
export function PluginServersSection({
  instances,
  onSetup,
  onFlash,
}: {
  instances: readonly PluginMediaServer[];
  onSetup: (instance: PluginMediaServer, step: PluginSetupStep) => void;
  onFlash: (flash: Flash) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const display = useTimeDisplay();
  const envReason = useEnvReadOnlyReason();
  const refresh = () => queryClient.invalidateQueries({ queryKey: pluginsKeys.mediaServers });
  const options = {
    onSettled: refresh,
    onError: (err: unknown) =>
      onFlash({
        kind: "error",
        text:
          pluginErrorCode(err) === "not_found"
            ? t("That server no longer exists")
            : errorText(err, t("An error occurred")),
      }),
  };

  const sync = useMutation({
    ...options,
    mutationFn: (i: PluginMediaServer) => syncInstance(i.plugin_slug, i.id),
    onSuccess: (_, i) =>
      onFlash({ kind: "info", text: t("Sync started for %{name}", { name: i.name }) }),
  });
  const test = useMutation({
    ...options,
    mutationFn: (i: PluginMediaServer) => checkInstance(i.plugin_slug, i.id),
    onMutate: () => onFlash({ kind: "info", text: t("Checking connection...") }),
  });
  const toggle = useMutation({
    ...options,
    mutationFn: (i: PluginMediaServer) => setInstanceEnabled(i.plugin_slug, i.id, !i.enabled),
  });
  const remove = useMutation({
    ...options,
    mutationFn: (i: PluginMediaServer) => deleteInstance(i.plugin_slug, i.id),
    onSuccess: (_, i) => onFlash({ kind: "info", text: t("%{name} deleted", { name: i.name }) }),
  });
  const removeEndpoint = useMutation({
    ...options,
    mutationFn: ({ i, endpoint }: { i: PluginMediaServer; endpoint: PluginEndpoint }) =>
      removeInstanceEndpoint(i.plugin_slug, i.id, endpoint),
  });

  return (
    <AdminSection
      id="plugin-servers"
      title={t("Plugin servers")}
      icon="puzzle-piece"
      count={instances.length}
    >
      <AdminList
        id="plugin-media-servers"
        items={instances}
        empty={t("No plugin servers.")}
        row={(instance) => {
          const { health, last_run: lastRun, read_only: readOnly } = instance;
          const locked = { disabled: readOnly, disabledReason: readOnly && envReason };
          return (
            <AdminRow
              key={instance.id}
              id={`plugin-instance-${instance.id}`}
              className={!instance.enabled && "opacity-60"}
              title={
                <>
                  <Hero name="puzzle-piece" className="w-5 h-5 text-base-content/60" />
                  {instance.name}
                  {readOnly && <EnvLockBadge />}
                </>
              }
              descriptor={t("%{name} plugin", { name: instance.plugin_name })}
              details={
                <>
                  {health.message && (
                    <div className="text-error/80 break-words">{health.message}</div>
                  )}
                  {health.action && !readOnly && (
                    <button
                      id={`plugin-instance-health-action-${instance.id}`}
                      type="button"
                      className="btn btn-warning btn-xs my-1"
                      onClick={() =>
                        onSetup(
                          instance,
                          health.action === "confirm_endpoints" ? "confirm-endpoints" : "start",
                        )
                      }
                    >
                      {health.action === "confirm_endpoints"
                        ? t("Confirm new addresses")
                        : t("Reconnect")}
                    </button>
                  )}
                  {lastRun && (
                    <div>
                      <span className={`badge badge-xs ${runStatusBadgeClass(lastRun.status)}`}>
                        {runLabel(t, lastRun)}
                      </span>{" "}
                      {lastRun.error && (
                        <span className="text-error/80 break-words">{lastRun.error}</span>
                      )}
                    </div>
                  )}
                  {instance.approved_endpoints.length > 0 && (
                    <ul className="font-mono">
                      {instance.approved_endpoints.map((endpoint, index) => (
                        <li
                          key={endpoint.label}
                          id={`plugin-instance-endpoint-${instance.id}-${index}`}
                          className="flex items-center gap-2"
                        >
                          <span className="break-all">{endpoint.label}</span>
                          {!readOnly && (
                            <button
                              id={`plugin-instance-endpoint-remove-${instance.id}-${index}`}
                              type="button"
                              className="btn btn-ghost btn-xs text-error"
                              aria-label={t("Remove address")}
                              onClick={() => {
                                if (
                                  window.confirm(
                                    t(
                                      "Remove this address? The plugin will no longer be able to reach it.",
                                    ),
                                  )
                                ) {
                                  removeEndpoint.mutate({ i: instance, endpoint });
                                }
                              }}
                            >
                              <Hero name="x-mark" className="w-3 h-3" />
                            </button>
                          )}
                        </li>
                      ))}
                    </ul>
                  )}
                  {instance.links.length > 0 && (
                    <ul className="flex flex-wrap gap-1">
                      {instance.links.map((link) => (
                        <li
                          key={link.id}
                          className={`badge badge-sm ${linkBadgeClass(link.status)}`}
                        >
                          {link.name}
                        </li>
                      ))}
                    </ul>
                  )}
                  {readOnly && <div>{t("Configured via environment variables, read-only")}</div>}
                </>
              }
              badges={
                <>
                  <span
                    className={`badge badge-sm badge-outline ${instance.enabled ? "badge-success" : "badge-ghost"}`}
                  >
                    {instance.enabled
                      ? t.pt("plugin instance", "Active")
                      : t.pt("plugin instance", "Inactive")}
                  </span>
                  <span
                    className={`badge badge-sm badge-outline gap-1 ${healthBadgeClass(health.status)}`}
                  >
                    {healthLabel(t, health.status)}
                  </span>
                  {health.checked_at && (
                    <span className="text-xs text-base-content/50">
                      {t("Checked %{time}", {
                        time: formatDisplay(health.checked_at, "time", display),
                      })}
                    </span>
                  )}
                </>
              }
              actions={
                <RowActions>
                  <RowAction
                    id={`plugin-instance-sync-${instance.id}`}
                    icon="arrow-path"
                    title={t("Sync now")}
                    onClick={() => sync.mutate(instance)}
                  />
                  <RowAction
                    id={`plugin-instance-test-${instance.id}`}
                    icon="signal"
                    title={t.pt("plugin instance", "Test")}
                    onClick={() => test.mutate(instance)}
                  />
                  {instance.setup && (
                    <>
                      <RowAction
                        id={`plugin-instance-accounts-${instance.id}`}
                        icon="user-group"
                        title={t("Accounts")}
                        {...locked}
                        onClick={() => onSetup(instance, "accounts")}
                      />
                      <RowAction
                        id={`plugin-instance-reconnect-${instance.id}`}
                        icon="key"
                        title={t("Reconnect")}
                        {...locked}
                        onClick={() => onSetup(instance, "start")}
                      />
                    </>
                  )}
                  <RowAction
                    id={`plugin-instance-toggle-${instance.id}`}
                    icon="power"
                    title={
                      instance.enabled
                        ? t.pt("plugin instance", "Disable")
                        : t.pt("plugin instance", "Enable")
                    }
                    {...locked}
                    onClick={() => toggle.mutate(instance)}
                  />
                  <RowAction
                    id={`plugin-instance-delete-${instance.id}`}
                    icon="trash"
                    title={t("Delete")}
                    destructive
                    {...locked}
                    onClick={() => {
                      if (
                        window.confirm(
                          t("Delete %{name}? Its account links and sync state are removed.", {
                            name: instance.name,
                          }),
                        )
                      ) {
                        remove.mutate(instance);
                      }
                    }}
                  />
                </RowActions>
              }
            />
          );
        }}
      />
    </AdminSection>
  );
}
