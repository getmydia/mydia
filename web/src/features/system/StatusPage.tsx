import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { showFlash } from "../../components/Flash";
import { nt, useT } from "../../i18n";
import { clientsQuery } from "../downloads/api";
import { indexersQuery } from "../indexers/api";
import { libraryPathsQuery } from "../settings/LibraryPathsPage";
import { AdminPage } from "./admin/AdminPage";
import { Hero, type HeroName } from "./admin/Hero";
import { AdminList, AdminRow, AdminSection, AppLink } from "./admin/kit";
import { roundFloat } from "./presentation";

type T = ReturnType<typeof useT>;

/** `admin_refresh_interval`: database and process figures refresh every 5 s. */
const REFRESH_MS = 5_000;

/** `MydiaWeb.Formatters.format_file_size/1`. */
export function formatFileSize(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined) {
    return "—";
  }
  if (bytes >= 1_099_511_627_776) {
    return `${roundFloat(bytes / 1_099_511_627_776, 2)} TB`;
  }
  if (bytes >= 1_073_741_824) {
    return `${roundFloat(bytes / 1_073_741_824, 2)} GB`;
  }
  if (bytes >= 1_048_576) {
    return `${roundFloat(bytes / 1_048_576, 2)} MB`;
  }
  if (bytes >= 1024) {
    return `${roundFloat(bytes / 1024, 2)} KB`;
  }
  return `${bytes} B`;
}

/** `format_uptime/1`. */
function formatUptime(t: T, total: number): string {
  const seconds = Math.floor(total);
  const minutes = Math.floor(seconds / 60);
  const hours = Math.floor(minutes / 60);
  const days = Math.floor(hours / 24);
  if (days > 0) {
    return t("%{days}d %{hours}h", { days, hours: hours % 24 });
  }
  if (hours > 0) {
    return t("%{hours}h %{minutes}m", { hours, minutes: minutes % 60 });
  }
  if (minutes > 0) {
    return t("%{minutes}m %{seconds}s", { minutes, seconds: seconds % 60 });
  }
  return t("%{seconds}s", { seconds });
}

/** A configuration count: "Configured" once there is one, the empty text at zero. */
function CountStat({
  icon,
  title,
  count,
  empty,
}: {
  icon: HeroName;
  title: string;
  count: number | null | undefined;
  empty: string;
}) {
  const t = useT();
  return (
    <div className="stat p-4 bg-base-200 rounded-lg">
      <div className="stat-figure text-primary">
        <Hero name={icon} className="w-8 h-8" />
      </div>
      <div className="stat-title">{title}</div>
      <div className="stat-value text-xl">{count ?? "—"}</div>
      <div className="stat-desc">
        {count === 0 ? empty : count == null ? null : t("Configured")}
      </div>
    </div>
  );
}

const SYSTEM_STAT = "stat p-3 sm:p-4 bg-base-200 rounded-lg";

const TOOL_STATE_TONES: Record<string, string> = {
  ready: "badge-success",
  downloading: "badge-info",
  failed: "badge-error",
  missing: "badge-warning",
  unsupported: "badge-ghost",
};

const TOOL_SOURCE_LABELS: Record<string, string> = {
  setting: "Setting",
  provisioned: "Provisioned",
  path: "PATH",
};

function toolStateLabel(t: T, state: string): string {
  return (
    {
      ready: t("Ready"),
      downloading: t("Downloading"),
      failed: t("Failed"),
      missing: t("Missing"),
      unsupported: t("Unsupported"),
    }[state] ?? state
  );
}

/** One media tool's row in the Media tools section. */
function ToolRow({ tool }: { tool: components["schemas"]["ToolStatus"] }) {
  const t = useT();
  const source = tool.source ? (TOOL_SOURCE_LABELS[tool.source] ?? tool.source) : null;
  const details =
    tool.path || tool.error ? (
      <>
        {tool.path && (
          <div className="flex flex-col sm:flex-row sm:items-center gap-1 sm:gap-2">
            <span className="text-base-content/70 text-xs">{t("Path")}</span>
            <code className="text-xs sm:text-sm bg-base-300 px-2 py-1 rounded truncate max-w-full">
              {tool.path}
            </code>
          </div>
        )}
        {tool.error && (
          <p className="text-error text-sm flex items-start gap-1.5">
            <Hero name="exclamation-circle" className="w-4 h-4 mt-0.5 shrink-0" />
            <span>{tool.error}</span>
          </p>
        )}
      </>
    ) : undefined;
  return (
    <AdminRow
      id={`status-tool-${tool.name}`}
      title={<span className="font-mono">{tool.name}</span>}
      descriptor={
        tool.version ? <span>{t("Version %{version}", { version: tool.version })}</span> : undefined
      }
      details={details}
      badges={
        <>
          {source && <span className="badge badge-ghost badge-sm">{source}</span>}
          <span className={`badge badge-sm ${TOOL_STATE_TONES[tool.state] ?? "badge-ghost"}`}>
            {toolStateLabel(t, tool.state)}
          </span>
        </>
      }
    />
  );
}

const updateKey = ["system", "update"];

/** Offers a newer release on a server that can install it by itself, and follows the update. */
function UpdateNotice({
  available,
  version,
}: {
  available: components["schemas"]["AvailableUpdate"] | null | undefined;
  version: string;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const update = useQuery({
    queryKey: updateKey,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/system/update");
      if (error || !data) {
        throw new Error("could not load the update status", { cause: error });
      }
      return data;
    },
    refetchInterval: REFRESH_MS,
  });
  const start = useMutation({
    mutationFn: async () => {
      const { data, error } = await api.POST("/api/v1/system/update");
      if (error || !data) {
        throw new Error("could not start the update", { cause: error });
      }
      return data;
    },
    onSuccess: (data) => queryClient.setQueryData(updateKey, data),
    onError: () => showFlash({ kind: "error", text: t("Could not start the update") }),
  });
  // The server now runs another version, whose pages this one does not have.
  const firstVersion = useRef(version);
  useEffect(() => {
    if (version !== firstVersion.current) {
      window.location.reload();
    }
  }, [version]);

  const status = update.data;
  if (!status || status.unsupported) {
    return null;
  }
  if (status.state === "installing" || status.state === "restarting") {
    return (
      <div id="status-update" role="status" className="alert alert-info shadow-sm">
        <span className="loading loading-spinner loading-sm" aria-hidden="true" />
        <span>
          {status.state === "installing"
            ? t("Downloading and installing the new version. Mydia restarts when it is done.")
            : t("The new version is installed. Mydia is restarting.")}
        </span>
      </div>
    );
  }
  if (!available) {
    return null;
  }
  const failed = status.state === "failed";
  return (
    <div
      id="status-update"
      role={failed ? "alert" : undefined}
      className={`alert shadow-sm ${failed ? "alert-error" : "alert-info"}`}
    >
      <Hero name={failed ? "exclamation-circle" : "arrow-up-circle"} className="w-5 h-5" />
      <div className="flex-1">
        <div className="font-medium">
          {failed
            ? t("Mydia %{version} could not be installed", { version: available.version })
            : t("Mydia %{version} is available", { version: available.version })}
        </div>
        <div className="text-sm opacity-80">
          {failed
            ? status.error
            : t("Mydia restarts to install it, which stops anything that is playing.")}
        </div>
      </div>
      <button
        type="button"
        className="btn btn-sm"
        disabled={start.isPending}
        onClick={() => start.mutate()}
      >
        {failed ? t("Retry") : t("Update now")}
      </button>
    </div>
  );
}

/** `/admin/status` (`AdminSystemLive.Index`): server, database and configuration figures. */
export function StatusPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const status = useQuery({
    queryKey: ["system", "status"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/system/status");
      if (error || !data) {
        throw new Error("could not load the server status", { cause: error });
      }
      return data;
    },
    refetchInterval: REFRESH_MS,
  });
  const paths = useQuery(libraryPathsQuery);
  const clients = useQuery(clientsQuery());
  const indexers = useQuery(indexersQuery());
  // Not polled: a wedged upgrade lasts hours.
  const upgrades = useQuery({
    queryKey: ["library", "upgrade-health"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/library/upgrades/health");
      if (error || !data) {
        throw new Error("could not load the upgrade health", { cause: error });
      }
      return data;
    },
  });
  const stuckUpgrades = upgrades.data?.stuck_upgrades ?? 0;
  const tools = useQuery({
    queryKey: ["system", "tools"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/system/tools");
      if (error || !data) {
        throw new Error("could not load the media tools status", { cause: error });
      }
      return data;
    },
    refetchInterval: REFRESH_MS,
  });
  const retryTools = useMutation({
    mutationFn: async () => {
      const { data, error } = await api.POST("/api/v1/system/tools/retry");
      if (error || !data) {
        throw new Error("could not start media tools provisioning", { cause: error });
      }
      return data;
    },
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ["system", "tools"] });
    },
  });

  useEffect(() => {
    document.title = `${t("Configuration - Status")} · Mydia`;
  }, [t]);

  const s = status.data;
  const db = s?.database;
  return (
    <AdminPage page="status">
      {status.isPending && (
        // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
        <span className="loading loading-spinner" aria-label={t("Loading...")} />
      )}
      {status.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {stuckUpgrades > 0 && (
        <div id="stuck-upgrades-alert" className="alert alert-warning shadow-sm">
          <Hero name="exclamation-triangle" className="w-5 h-5" />
          <div className="flex-1">
            <div className="font-medium">
              {nt(
                "%{count} file is stuck mid-upgrade",
                "%{count} files are stuck mid-upgrade",
                stuckUpgrades,
              )}
            </div>
            <div className="text-sm opacity-80">
              {t(
                "Each one is holding its replacement and the copy it was meant to replace, so that disk space stays spoken for until the upgrade finishes. This happens when the finalize step never ran or failed after import. Look for failed %{worker} jobs.",
                { worker: "UpgradeFinalize" },
              )}
            </div>
          </div>
          <AppLink to="/admin/jobs" className="btn btn-sm">
            {t("View jobs")}
          </AppLink>
        </div>
      )}
      {s && db && (
        <>
          <UpdateNotice available={s.system.available_update} version={s.system.app_version} />
          <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
            <AdminSection id="status-system" title={t("System")} icon="server">
              <div className="grid grid-cols-2 gap-2 sm:gap-4">
                <div className={SYSTEM_STAT}>
                  <div className="stat-title text-xs sm:text-sm">{t("Version")}</div>
                  <div className="stat-value text-base sm:text-xl">
                    <AppLink
                      to="/changelog"
                      className="link link-hover max-sm:inline-flex max-sm:items-center max-sm:min-h-6"
                    >
                      {s.system.app_version}
                    </AppLink>
                    {s.system.dev_mode && (
                      <span className="badge badge-warning badge-xs sm:badge-sm ml-1">
                        {t("dev")}
                      </span>
                    )}
                  </div>
                  {s.system.available_update && (
                    <div className="stat-desc mt-1">
                      <a
                        id="status-update-available"
                        href={s.system.available_update.url ?? undefined}
                        target="_blank"
                        rel="noopener noreferrer"
                        className="badge badge-info badge-sm gap-1 hover:brightness-110"
                      >
                        <Hero name="arrow-up-circle" className="size-3.5" />
                        {t("%{version} available", { version: s.system.available_update.version })}
                      </a>
                    </div>
                  )}
                </div>
                {/* SIMPLIFIED(page:/admin/status): the compiler version stands where Elixir shows its Elixir version. */}
                <div className={SYSTEM_STAT}>
                  <div className="stat-title text-xs sm:text-sm">Rust</div>
                  <div className="stat-value text-base sm:text-xl">
                    {s.system.runtime_version.replace(/^rustc /, "")}
                  </div>
                </div>
                <div className={SYSTEM_STAT}>
                  <div className="stat-title text-xs sm:text-sm">{t("Memory")}</div>
                  <div className="stat-value text-base sm:text-xl">
                    {formatFileSize(s.system.memory_used_bytes)}
                  </div>
                </div>
                <div className={SYSTEM_STAT}>
                  <div className="stat-title text-xs sm:text-sm">{t("Uptime")}</div>
                  <div className="stat-value text-base sm:text-xl">
                    {formatUptime(t, s.system.uptime_seconds)}
                  </div>
                </div>
              </div>
            </AdminSection>

            <AdminSection
              id="status-database"
              title={t("Database")}
              icon="circle-stack"
              actions={
                <span
                  className={`badge badge-sm sm:badge-md ${db.healthy ? "badge-success" : "badge-error"}`}
                >
                  {db.healthy ? t("Healthy") : t("Unhealthy")}
                </span>
              }
            >
              <div className="space-y-2 sm:space-y-3 bg-base-200 rounded-lg p-3 sm:p-5">
                {db.adapter === "postgres" ? (
                  <>
                    <div className="flex justify-between items-center gap-2">
                      <span className="text-base-content/70 text-sm">{t("Adapter")}</span>
                      <span className="badge badge-info badge-sm">PostgreSQL</span>
                    </div>
                    <div className="flex flex-col sm:flex-row sm:justify-between sm:items-center gap-1 sm:gap-2">
                      <span className="text-base-content/70 text-sm">{t("Host")}</span>
                      <code className="text-xs sm:text-sm bg-base-300 px-2 py-1 rounded truncate">
                        {db.hostname}:{db.port}
                      </code>
                    </div>
                    <div className="flex flex-col sm:flex-row sm:justify-between sm:items-center gap-1 sm:gap-2">
                      <span className="text-base-content/70 text-sm">{t("Database")}</span>
                      <code className="text-xs sm:text-sm bg-base-300 px-2 py-1 rounded truncate">
                        {db.database}
                      </code>
                    </div>
                    <div className="flex justify-between items-center gap-2">
                      <span className="text-base-content/70 text-sm">{t("Size")}</span>
                      <span className="font-medium text-sm">
                        {db.size_bytes === null || db.size_bytes === undefined
                          ? t("Unknown")
                          : formatFileSize(db.size_bytes)}
                      </span>
                    </div>
                  </>
                ) : (
                  <>
                    <div className="flex justify-between items-center gap-2">
                      <span className="text-base-content/70 text-sm">{t("Adapter")}</span>
                      <span className="badge badge-info badge-sm">SQLite</span>
                    </div>
                    <div className="flex flex-col sm:flex-row sm:justify-between sm:items-center gap-1 sm:gap-2">
                      <span className="text-base-content/70 text-sm">{t("Location")}</span>
                      <code className="text-xs sm:text-sm bg-base-300 px-2 py-1 rounded truncate max-w-full sm:max-w-[250px]">
                        {db.path}
                      </code>
                    </div>
                    <div className="flex justify-between items-center gap-2">
                      <span className="text-base-content/70 text-sm">{t("Size")}</span>
                      <span className="font-medium text-sm">
                        {formatFileSize(db.size_bytes ?? 0)}
                      </span>
                    </div>
                    <div className="flex justify-between items-center gap-2">
                      <span className="text-base-content/70 text-sm">{t("Exists")}</span>
                      <span
                        className={`badge badge-sm ${db.exists ? "badge-success" : "badge-error"}`}
                      >
                        {db.exists ? t("Yes") : t("No")}
                      </span>
                    </div>
                  </>
                )}
              </div>
            </AdminSection>
          </div>

          <AdminSection
            id="status-configuration"
            title={t("Configuration")}
            icon="adjustments-horizontal"
          >
            <div className="grid grid-cols-1 md:grid-cols-3 gap-4">
              <CountStat
                icon="folder"
                title={t("Library Paths")}
                count={paths.data?.length}
                empty={t("No paths configured")}
              />
              <CountStat
                icon="arrow-down-tray"
                title={t("Download Clients")}
                count={clients.data?.length}
                empty={t("No clients configured")}
              />
              <CountStat
                icon="magnifying-glass"
                title={t("Indexers")}
                count={indexers.data?.length}
                empty={t("No indexers configured")}
              />
            </div>
          </AdminSection>

          <AdminSection
            id="status-tools"
            title={t("Media tools")}
            icon="cog-6-tooth"
            actions={
              <button
                id="status-tools-retry"
                type="button"
                className="btn btn-sm"
                disabled={retryTools.isPending}
                onClick={() => retryTools.mutate()}
              >
                {retryTools.isPending ? (
                  <span className="loading loading-spinner loading-xs" />
                ) : (
                  <Hero name="arrow-path" className="w-4 h-4" />
                )}
                {t("Retry")}
              </button>
            }
          >
            {tools.isPending && (
              // biome-ignore lint/a11y/useAriaPropsSupportedByRole: matches the page's loading spinner
              <span className="loading loading-spinner" aria-label={t("Loading media tools...")} />
            )}
            {tools.isError && (
              <div role="alert" className="alert alert-error">
                <span>{t("An error occurred")}</span>
              </div>
            )}
            {retryTools.isError && (
              <div role="alert" className="alert alert-error">
                <span>{t("An error occurred")}</span>
              </div>
            )}
            {tools.data && (
              <>
                <div
                  id="status-tools-summary"
                  className="flex flex-wrap items-center gap-2 text-sm bg-base-200 rounded-lg p-3"
                >
                  <span className="text-base-content/70">{t("Tools directory")}</span>
                  <code className="text-xs sm:text-sm bg-base-300 px-2 py-1 rounded truncate max-w-full">
                    {tools.data.tools_dir}
                  </code>
                  <span className="text-base-content/70">{t("Auto-provision")}</span>
                  <span
                    className={`badge badge-sm ${tools.data.auto_provision ? "badge-success" : "badge-ghost"}`}
                  >
                    {tools.data.auto_provision ? t("Enabled") : t("Disabled")}
                  </span>
                </div>
                <AdminList
                  id="status-tools-list"
                  items={tools.data.tools}
                  row={(tool) => <ToolRow key={tool.name} tool={tool} />}
                  empty={t("No media tools reported.")}
                />
              </>
            )}
          </AdminSection>
        </>
      )}
    </AdminPage>
  );
}
