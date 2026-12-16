import { useQuery } from "@tanstack/react-query";
import { type ReactNode, useEffect } from "react";
import { api } from "../../api/client";
import { useT } from "../../i18n";
import { libraryPathsQuery } from "../settings/LibraryPathsPage";
import { Icon, type IconName } from "./icons";
import { roundFloat } from "./presentation";

type T = ReturnType<typeof useT>;

/** `admin_refresh_interval`: database and process figures refresh every 5 s. */
const REFRESH_MS = 5_000;

/** `MydiaWeb.Formatters.format_file_size/1`. */
export function formatFileSize(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined) return "—";
  if (bytes >= 1_099_511_627_776) return `${roundFloat(bytes / 1_099_511_627_776, 2)} TB`;
  if (bytes >= 1_073_741_824) return `${roundFloat(bytes / 1_073_741_824, 2)} GB`;
  if (bytes >= 1_048_576) return `${roundFloat(bytes / 1_048_576, 2)} MB`;
  if (bytes >= 1024) return `${roundFloat(bytes / 1024, 2)} KB`;
  return `${bytes} B`;
}

/** `format_uptime/1`. */
function formatUptime(t: T, total: number): string {
  const seconds = Math.floor(total);
  const minutes = Math.floor(seconds / 60);
  const hours = Math.floor(minutes / 60);
  const days = Math.floor(hours / 24);
  if (days > 0) return t("%{days}d %{hours}h", { days, hours: hours % 24 });
  if (hours > 0) return t("%{hours}h %{minutes}m", { hours, minutes: minutes % 60 });
  if (minutes > 0) return t("%{minutes}m %{seconds}s", { minutes, seconds: seconds % 60 });
  return t("%{seconds}s", { seconds });
}

/** `admin_section/1`: a titled region with optional header actions. */
function Section({
  id,
  title,
  icon,
  actions,
  children,
}: {
  id: string;
  title: string;
  icon: IconName;
  actions?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section id={id} aria-labelledby={`${id}-title`} className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id={`${id}-title`} className="flex items-center gap-2 text-lg font-semibold">
          <Icon name={icon} className="h-5 w-5 opacity-60" />
          {title}
        </h2>
        {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
      </div>
      {children}
    </section>
  );
}

function Stat({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="stat rounded-lg bg-base-200 p-3 sm:p-4">
      <div className="stat-title text-xs sm:text-sm">{title}</div>
      <div className="stat-value text-base sm:text-xl">{children}</div>
    </div>
  );
}

function Row({ label, children, stacked = false }: { label: string; children: ReactNode; stacked?: boolean }) {
  return (
    <div
      className={
        stacked
          ? "flex flex-col gap-1 sm:flex-row sm:items-center sm:justify-between sm:gap-2"
          : "flex items-center justify-between gap-2"
      }
    >
      <span className="text-sm text-base-content/70">{label}</span>
      {children}
    </div>
  );
}

const Code = ({ children }: { children: ReactNode }) => (
  <code className="truncate rounded bg-base-300 px-2 py-1 text-xs sm:max-w-[250px] sm:text-sm">{children}</code>
);

/** A configuration count; `null` (a slice not ported yet) shows "—" without a description. */
function CountStat({
  icon,
  title,
  count,
  empty,
  failed = false,
}: {
  icon: IconName;
  title: string;
  count: number | null | undefined;
  empty: string;
  /** The count could not be loaded. */
  failed?: boolean;
}) {
  const t = useT();
  const known = typeof count === "number";
  return (
    <div className="stat rounded-lg bg-base-200 p-4">
      <div className="stat-figure text-primary">
        <Icon name={icon} className="h-8 w-8" />
      </div>
      <div className="stat-title">{title}</div>
      <div className="stat-value text-xl">{known ? count : "—"}</div>
      {failed ? (
        <div className="stat-desc text-error">{t("An error occurred")}</div>
      ) : (
        known && <div className="stat-desc">{count === 0 ? empty : t("Configured")}</div>
      )}
    </div>
  );
}

/** `/admin/status` (`AdminSystemLive.Index`): server, database and configuration figures. */
export function StatusPage() {
  const t = useT();
  const status = useQuery({
    queryKey: ["system", "status"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/system/status");
      if (error || !data) throw new Error("could not load the server status", { cause: error });
      return data;
    },
    refetchInterval: REFRESH_MS,
  });
  const paths = useQuery(libraryPathsQuery);

  useEffect(() => {
    document.title = `${t("Configuration - Status")} · Mydia`;
  }, [t]);

  const s = status.data;
  const db = s?.database;
  return (
    <div className="space-y-4">
      <div className="mb-6 flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <h1 id="admin-page-title" className="text-3xl font-bold">
          {t("System")}
        </h1>
      </div>
      {status.isPending && <span className="loading loading-spinner" aria-label={t("Loading...")} />}
      {status.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {s && db && (
        <>
          <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
            <Section id="status-system" title={t("System")} icon="server">
              <div className="grid grid-cols-2 gap-2 sm:gap-4">
                <Stat title={t("Version")}>
                  {s.system.app_version}
                  {s.system.dev_mode && <span className="badge badge-warning badge-xs ml-1 sm:badge-sm">{t("dev")}</span>}
                </Stat>
                <Stat title={t("Memory")}>{formatFileSize(s.system.memory_used_bytes)}</Stat>
                <Stat title={t("Uptime")}>{formatUptime(t, s.system.uptime_seconds)}</Stat>
              </div>
            </Section>

            <Section
              id="status-database"
              title={t("Database")}
              icon="circle-stack"
              actions={
                <span className={`badge badge-sm sm:badge-md ${db.healthy ? "badge-success" : "badge-error"}`}>
                  {db.healthy ? t("Healthy") : t("Unhealthy")}
                </span>
              }
            >
              <div className="space-y-2 rounded-lg bg-base-200 p-3 sm:space-y-3 sm:p-5">
                {db.adapter === "postgres" ? (
                  <>
                    <Row label={t("Adapter")}>
                      <span className="badge badge-info badge-sm">PostgreSQL</span>
                    </Row>
                    <Row label={t("Host")} stacked>
                      <Code>{db.hostname ? `${db.hostname}:${db.port ?? ""}` : "—"}</Code>
                    </Row>
                    <Row label={t("Database")} stacked>
                      <Code>{db.database}</Code>
                    </Row>
                    <Row label={t("Size")}>
                      <span className="text-sm font-medium">
                        {db.size_bytes === null || db.size_bytes === undefined ? t("Unknown") : formatFileSize(db.size_bytes)}
                      </span>
                    </Row>
                  </>
                ) : (
                  <>
                    <Row label={t("Adapter")}>
                      <span className="badge badge-info badge-sm">SQLite</span>
                    </Row>
                    <Row label={t("Location")} stacked>
                      <Code>{db.path}</Code>
                    </Row>
                    <Row label={t("Size")}>
                      <span className="text-sm font-medium">{formatFileSize(db.size_bytes)}</span>
                    </Row>
                    <Row label={t("Exists")}>
                      <span className={`badge badge-sm ${db.exists ? "badge-success" : "badge-error"}`}>
                        {db.exists ? t("Yes") : t("No")}
                      </span>
                    </Row>
                  </>
                )}
              </div>
            </Section>
          </div>

          <Section id="status-configuration" title={t("Configuration")} icon="adjustments-horizontal">
            <div className="grid grid-cols-1 gap-4 md:grid-cols-3">
              <CountStat
                icon="folder"
                title={t("Library Paths")}
                count={paths.data?.length}
                empty={t("No paths configured")}
                failed={paths.isError}
              />
              <CountStat
                icon="arrow-down-tray"
                title={t("Download Clients")}
                count={s.counts.download_clients}
                empty={t("No clients configured")}
              />
              <CountStat
                icon="magnifying-glass"
                title={t("Indexers")}
                count={s.counts.indexers}
                empty={t("No indexers configured")}
              />
            </div>
          </Section>
        </>
      )}
    </div>
  );
}
