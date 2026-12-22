import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { atLeast, useMe } from "../../app/auth";
import { backdropUrl, posterUrl } from "../../app/media";
import { useT } from "../../i18n";
import { FatalAlertsCard, useHealthAlerts } from "../system/healthAlerts";
import { episodeCode, shortDate } from "./dateNames";
import { HeroIcon } from "./HeroIcon";
import {
  cells,
  defaultKeys,
  hidden as hiddenWidgets,
  resolveWidgets as resolve,
  toggle,
  type WidgetKey,
} from "./homeLayout";
import { Icon } from "./icons";
import { DetailLink } from "./PosterCard";
import {
  BACKDROP_CARD_FLUID,
  PosterCardBody,
  PosterCardRailSkeleton,
  PosterFigure,
  PosterRail,
  RAIL_CARD_FLUID,
} from "./Rails";
import { usePageTitle } from "./usePageTitle";

/**
 * The server answers the nested list routes (`/downloads`, `/indexers`) without their trailing
 * slash, which is how the OpenAPI document spells them, so the request drops it.
 */
const withoutTrailingSlash = (request: Request) =>
  globalThis.fetch(new Request(request.url.replace(/\/$/, ""), request));

type Home = components["schemas"]["LibraryHome"];
type Added = components["schemas"]["LibraryRecentlyAdded"];
type Entry = components["schemas"]["LibraryCalendarEntry"];
type Storage = components["schemas"]["LibraryStorage"];
type Item = components["schemas"]["DiscoverItem"];
type T = ReturnType<typeof useT>;

export { resolve as resolveWidgets };

export const homeQuery = {
  queryKey: ["library", "home"],
  queryFn: async (): Promise<Home> => {
    const { data, error } = await api.GET("/api/v1/library/home");
    if (error || !data) {
      throw new Error("could not load home", { cause: error });
    }
    return data;
  },
} as const;

export const detailPath = (type: string, id: string) =>
  `/${type === "movie" ? "movies" : "tv"}/${id}`;

/** `DashboardLive.Text.format_bytes/1`. */
function formatBytes(bytes: number): string {
  const round = (n: number, d: number) => {
    const s = String(Math.round(n * 10 ** d) / 10 ** d);
    return s.includes(".") ? s : `${s}.0`;
  };
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 ** 2) {
    return `${round(bytes / 1024, 1)} KB`;
  }
  if (bytes < 1024 ** 3) {
    return `${round(bytes / 1024 ** 2, 1)} MB`;
  }
  if (bytes < 1024 ** 4) {
    return `${round(bytes / 1024 ** 3, 1)} GB`;
  }
  return `${round(bytes / 1024 ** 4, 2)} TB`;
}

function addedCaption(t: T, count: number, fallback: string) {
  return count > 0 ? t.nt("%{count} added this week", "%{count} added this week", count) : fallback;
}

/** The eight empty zones daisyUI's `hover-3d` reads the pointer from. */
const Hover3dZones = () => (
  <>
    {Array.from({ length: 8 }, (_, i) => (
      // biome-ignore lint/suspicious/noArrayIndexKey: fixed, identical hover zones whose identity is their position
      <div key={i} />
    ))}
  </>
);

function StatTile({
  id,
  icon,
  label,
  value,
  caption,
  href,
  detail,
}: {
  id: string;
  icon: string;
  label: string;
  value: ReactNode;
  caption: string;
  href?: string;
  detail?: ReactNode;
}) {
  const body = (
    <div className="card-body">
      <h2 className="card-title">
        <HeroIcon name={icon} className="h-6 w-6 text-primary" /> {label}
      </h2>
      <p className="text-3xl font-bold">{value}</p>
      <p className="text-sm text-base-content/60">{caption}</p>
      {detail}
    </div>
  );
  if (!href) {
    return (
      <div id={id} className="card bg-base-100 shadow-sm">
        {body}
      </div>
    );
  }
  return (
    <DetailLink href={href} id={id} className="hover-3d grid w-full">
      <div className="card h-full bg-base-100 shadow-sm">{body}</div>
      <Hover3dZones />
    </DetailLink>
  );
}

type Activity = { active: number; speed: number | null; progress: number | null };

// SIMPLIFIED(page:/): Elixir's `ActivitySummary` counts on the stored `error_message`; the list
// view only carries the live-enriched one (a download whose client is gone reads as failed), so the
// count here is lower than Elixir's whenever a client is missing. A full port needs the downloads
// slice to expose the summary.
/** `Downloads.activity_summary/0`, from the downloads list: what is neither done, failed nor on its way out. */
function useDownloadActivity(): Activity {
  const query = useQuery({
    queryKey: ["library", "home", "downloads"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/downloads/", { fetch: withoutTrailingSlash });
      if (error || !data) {
        throw new Error("could not load downloads", { cause: error });
      }
      return data.data;
    },
    refetchInterval: (q) => ((q.state.data ?? []).some(isActive) ? 5000 : false),
    retry: false,
  });
  const active = (query.data ?? []).filter(isActive);
  const live = active.filter((d) => d.in_client);
  const speed = live.length > 0 ? live.reduce((a, d) => a + (d.download_speed ?? 0), 0) : null;
  const sized = live.filter((d) => d.size > 0);
  const total = sized.reduce((a, d) => a + d.size, 0);
  const done = sized.reduce(
    (a, d) => a + (d.size * Math.min(Math.max(d.progress ?? 0, 0), 100)) / 100,
    0,
  );
  return { active: active.length, speed, progress: total > 0 ? done / total : null };
}

function isActive(d: components["schemas"]["DownloadView"]): boolean {
  // The stored columns, not the live-enriched view of them (`completed_at` follows the client).
  return !d.db_completed_at && !d.import_failed_at && !d.removal_requested_at && !d.error_message;
}

function downloadsCaption(t: T, a: Activity): string {
  if (a.active === 0) {
    return t("Nothing downloading");
  }
  const count = t.nt("%{count} downloading", "%{count} downloading", a.active, { count: a.active });
  return a.speed === null
    ? count
    : `${count} · ${t("%{speed}/s", { speed: formatBytes(a.speed) })}`;
}

type Segment = { key: string; label: string; cls: string; percent: number };

/** `Components.storage_segments/2`. */
function storageSegments(t: T, storage: Storage): Segment[] {
  const b = storage.breakdown;
  const seg = (key: string, label: string, cls: string, bytes: number, whole: number): Segment => ({
    key,
    label,
    cls,
    percent: whole > 0 ? Math.round((bytes / whole) * 10000) / 100 : 0,
  });
  const library = (whole: number) => [
    seg("movies", t("Movies"), "bg-primary", b.movies, whole),
    seg("tv", t("TV"), "bg-secondary", b.tv, whole),
    seg("other", t("Other"), "bg-accent", b.other, whole),
  ];
  const cap = storage.capacity;
  if (cap && cap.total > 0) {
    const outside = Math.max(cap.total - cap.free - b.total, 0);
    return [
      ...library(cap.total),
      seg("outside", t("Other files"), "bg-base-content/30", outside, cap.total),
      seg("free", t("Free"), "bg-base-300", cap.free, cap.total),
    ].filter((s) => s.percent !== 0);
  }
  if (b.total === 0) {
    return [];
  }
  return library(b.total).filter((s) => s.percent !== 0);
}

function StorageBar({ storage }: { storage: Storage }) {
  const t = useT();
  const segments = storageSegments(t, storage);
  if (segments.length === 0) {
    return null;
  }
  return (
    <div id="storage-bar" className="mt-3">
      <div className="flex h-2 w-full overflow-hidden rounded-full bg-base-200">
        {segments.map((s) => (
          <div
            key={s.key}
            id={`storage-bar-${s.key}`}
            className={`h-full ${s.cls}`}
            style={{ width: `${s.percent}%` }}
            title={s.label}
          />
        ))}
      </div>
      <ul className="mt-2 flex flex-wrap gap-x-3 gap-y-1 text-xs text-base-content/60">
        {segments.map((s) => (
          <li key={s.key} className="flex items-center gap-1">
            <span className={`inline-block h-2 w-2 rounded-full ${s.cls}`} />
            {s.label}
          </li>
        ))}
      </ul>
    </div>
  );
}

function LibraryStats({ stats, admin }: { stats: Home["stats"]; admin: boolean }) {
  const t = useT();
  const downloads = useDownloadActivity();
  const storage = useQuery({
    queryKey: ["library", "home", "storage"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/library/storage");
      if (error || !data) {
        throw new Error("could not load storage", { cause: error });
      }
      return data;
    },
    retry: false,
  });
  const episodes = t.nt("%{count} episode", "%{count} episodes", stats.downloaded_episodes);
  const breakdown = storage.data?.breakdown;
  const cap = storage.data?.capacity;
  return (
    <div
      id="library-stats-widget"
      className="mb-6 grid grid-cols-2 gap-3 md:mb-8 md:grid-cols-2 md:gap-4 lg:grid-cols-4"
    >
      <StatTile
        id="stat-tile-movies"
        icon="hero-film"
        label={t("Movies")}
        value={stats.movies}
        caption={addedCaption(t, stats.movies_added_7d, t("Total movies"))}
        href="/movies"
      />
      <StatTile
        id="stat-tile-tv-shows"
        icon="hero-tv"
        label={t("TV Shows")}
        value={stats.tv_shows}
        caption={`${addedCaption(t, stats.tv_shows_added_7d, t("Total series"))} · ${episodes}`}
        href="/tv"
      />
      <StatTile
        id="stat-tile-downloads"
        icon="hero-arrow-down-tray"
        label={t("Downloads")}
        value={downloads.active}
        caption={downloadsCaption(t, downloads)}
        href="/downloads"
        detail={
          downloads.progress !== null && (
            <progress
              id="downloads-progress"
              className="progress progress-primary mt-3 w-full"
              value={Math.round(downloads.progress * 100)}
              max={100}
            />
          )
        }
      />
      <StatTile
        id="stat-tile-storage"
        icon="hero-circle-stack"
        label={t("Storage")}
        value={formatBytes(breakdown?.total ?? 0)}
        caption={
          cap && cap.total > 0
            ? t("of %{size} (%{percent}%)", {
                size: formatBytes(cap.total),
                percent: Math.round(((cap.total - cap.free) / cap.total) * 100),
              })
            : t("Total storage used")
        }
        href={admin ? "/admin/library-paths" : undefined}
        detail={storage.data && <StorageBar storage={storage.data} />}
      />
    </div>
  );
}

type Rollup = { healthy: number; unhealthy: number; unknown: number; total: number; state: string };

/** `Health.Rollup.from_status_map/1` over a list of statuses. */
function rollupOf(statuses: string[]): Rollup {
  const live = statuses.filter((s) => s !== "disabled");
  const healthy = live.filter((s) => s === "healthy").length;
  const unhealthy = live.filter((s) => s === "unhealthy").length;
  const unknown = live.filter((s) => s === "unknown").length;
  const total = live.length;
  const state =
    total === 0
      ? "none"
      : unknown === total
        ? "checking"
        : unhealthy === total
          ? "down"
          : unhealthy > 0
            ? "degraded"
            : "ok";
  return { healthy, unhealthy, unknown, total, state };
}

/** `StatusLabels.rollup/1`. */
function rollupLabel(t: T, r: Rollup): string {
  if (r.state === "none") {
    return "";
  }
  if (r.state === "checking") {
    return t("Checking…");
  }
  if (r.unknown > 0) {
    return t("%{healthy}/%{total} healthy, %{unknown} checking", {
      healthy: r.healthy,
      total: r.total,
      unknown: r.unknown,
    });
  }
  return t("%{healthy}/%{total} healthy", { healthy: r.healthy, total: r.total });
}

const STATE_BADGE: Record<string, string> = {
  ok: "badge-success text-success-content",
  degraded: "badge-warning text-warning-content",
  down: "badge-error text-error-content",
};

function HealthTile({
  id,
  href,
  icon,
  label,
  children,
}: {
  id: string;
  href: string;
  icon: string;
  label: string;
  children: ReactNode;
}) {
  return (
    <DetailLink href={href} id={id} className="hover-3d grid w-full">
      <div className="card h-full border border-base-content/5 bg-base-100 shadow-sm">
        <div className="card-body flex h-full flex-col justify-between p-4">
          <div className="flex items-center justify-between gap-2">
            <span className="truncate text-sm font-medium">{label}</span>
            <HeroIcon name={icon} className="h-4 w-4 shrink-0 text-base-content/60" />
          </div>
          <div className="mt-2">{children}</div>
        </div>
      </div>
      <Hover3dZones />
    </DetailLink>
  );
}

// SIMPLIFIED(page:/): the Indexers tile counts configured indexers only; Elixir also merges the
// enabled Cardigann library trackers (`CardigannSummary.status_map/0`) and shows the Cardigann and
// FlareSolverr sublines. The fatal health alerts card above the widgets is not ported either.
function SystemHealth({ compact }: { compact: boolean }) {
  const t = useT();
  const clients = useQuery({
    queryKey: ["library", "home", "clients"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/downloads/clients");
      if (error || !data) {
        throw new Error("could not load clients", { cause: error });
      }
      return data.data;
    },
    retry: false,
  });
  const indexers = useQuery({
    queryKey: ["library", "home", "indexers"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/indexers/", { fetch: withoutTrailingSlash });
      if (error || !data) {
        throw new Error("could not load indexers", { cause: error });
      }
      return data.data;
    },
    retry: false,
  });
  const servers = useQuery({
    queryKey: ["library", "home", "media-servers"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/media-servers/health");
      if (error || !data) {
        throw new Error("could not load media servers", { cause: error });
      }
      return data;
    },
    retry: false,
  });
  const trash = useQuery({
    queryKey: ["library", "home", "trash"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/library/trash");
      if (error || !data) {
        throw new Error("could not load the trash", { cause: error });
      }
      return data.summary;
    },
    retry: false,
  });
  const duplicates = useQuery({
    queryKey: ["library", "home", "duplicates"],
    queryFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/library/duplicates/plan", {
        body: { keepers: {} },
      });
      if (!response.ok || error || !data) {
        throw new Error("could not plan duplicates", { cause: error });
      }
      return data.decisions.length;
    },
    retry: false,
  });

  const clientsRollup = rollupOf(
    (clients.data ?? []).filter((c) => c.enabled).map((c) => c.health.status),
  );
  // While a list is loading (an indexer check can take a moment) its tile counts as checking.
  const indexersRollup = indexers.isPending
    ? rollupOf(["unknown"])
    : rollupOf((indexers.data ?? []).filter((i) => i.enabled).map((i) => i.health.status));
  const serversRollup = rollupOf(Object.values(servers.data ?? {}).map((h) => h.status));
  const summary = trash.data ?? { count: 0, bytes: 0 };

  const rollupTile = (
    id: string,
    href: string,
    icon: string,
    label: string,
    r: Rollup,
    empty?: string,
  ) => (
    <HealthTile id={id} href={href} icon={icon} label={label}>
      <div className="flex items-center gap-2">
        <span className={`badge badge-sm font-medium ${STATE_BADGE[r.state] ?? "badge-ghost"}`}>
          {r.state === "none" ? empty : rollupLabel(t, r)}
        </span>
      </div>
    </HealthTile>
  );

  return (
    <div id="system-health-widget" className="mb-6 md:mb-8">
      <div className="mb-3 flex items-center gap-3 md:mb-4">
        <h2 className="truncate text-lg font-semibold md:text-xl">{t("System Health")}</h2>
      </div>
      <div
        className={`grid grid-cols-2 gap-3 md:grid-cols-3 md:gap-4 ${compact ? "xl:grid-cols-2 2xl:grid-cols-5" : "lg:grid-cols-5"}`}
      >
        {clientsRollup.state !== "none" &&
          rollupTile(
            "health-tile-clients",
            "/admin/clients",
            "hero-arrow-down-tray",
            t("Clients"),
            clientsRollup,
          )}
        {rollupTile(
          "health-tile-indexers",
          "/admin/indexers",
          "hero-magnifying-glass",
          t("Indexers"),
          indexersRollup,
          t("Not set up"),
        )}
        {serversRollup.state !== "none" &&
          rollupTile(
            "health-tile-media-servers",
            "/admin/media-servers",
            "hero-server-stack",
            t("Media Servers"),
            serversRollup,
          )}
        <HealthTile
          id="health-tile-duplicates"
          href="/admin/duplicates"
          icon="hero-document-duplicate"
          label={t("Duplicates")}
        >
          {duplicates.isError ? (
            <span className="badge badge-ghost badge-sm font-medium">{t("Unavailable")}</span>
          ) : duplicates.data === undefined ? (
            <span className="badge badge-ghost badge-sm font-medium">{t("Checking…")}</span>
          ) : duplicates.data === 0 ? (
            <span className="badge badge-success badge-sm font-medium">{t("None")}</span>
          ) : (
            <span className="badge badge-warning badge-sm font-medium">
              {t.nt("%{count} to review", "%{count} to review", duplicates.data, {
                count: duplicates.data,
              })}
            </span>
          )}
        </HealthTile>
        <HealthTile id="health-tile-trash" href="/admin/trash" icon="hero-trash" label={t("Trash")}>
          <span className="text-sm font-semibold text-base-content/80">
            {summary.count === 0
              ? t("Empty")
              : t.nt("%{count} file · %{size}", "%{count} files · %{size}", summary.count, {
                  count: summary.count,
                  size: formatBytes(summary.bytes),
                })}
          </span>
        </HealthTile>
      </div>
    </div>
  );
}

type Color = "primary" | "secondary" | "accent" | "warning";
const COLOR_BG: Record<Color, string> = {
  primary: "bg-primary/10",
  secondary: "bg-secondary/10",
  accent: "bg-accent/10",
  warning: "bg-warning/10",
};
const COLOR_TEXT: Record<Color, string> = {
  primary: "text-primary",
  secondary: "text-secondary",
  accent: "text-accent",
  warning: "text-warning",
};

function QuickAction({
  id,
  href,
  icon,
  title,
  description,
  color,
  badge,
  borderClass,
  compact,
}: {
  id: string;
  href: string;
  icon: string;
  title: string;
  description: string;
  color: Color;
  badge?: number;
  borderClass?: string;
  compact: boolean;
}) {
  return (
    <DetailLink href={href} id={id} className="hover-3d grid w-full">
      <div className={["card h-full bg-base-100 shadow-sm", borderClass].filter(Boolean).join(" ")}>
        <div className={`card-body flex-row items-center ${compact ? "gap-3 p-4" : "gap-4"}`}>
          <div
            className={`flex shrink-0 items-center justify-center rounded-full ${compact ? "h-9 w-9" : "h-12 w-12"} ${COLOR_BG[color]}`}
          >
            <HeroIcon
              name={icon}
              className={`${compact ? "h-5 w-5" : "h-6 w-6"} ${COLOR_TEXT[color]}`}
            />
          </div>
          <div className="min-w-0 flex-1">
            <h3 className={`font-semibold ${compact ? "leading-tight" : "truncate"}`}>{title}</h3>
            {!compact && <p className="truncate text-sm text-base-content/60">{description}</p>}
          </div>
          {badge !== undefined && <div className="badge badge-warning shrink-0">{badge}</div>}
        </div>
      </div>
      <Hover3dZones />
    </DetailLink>
  );
}

function QuickActions({ role, compact }: { role: string | undefined; compact: boolean }) {
  const t = useT();
  const requests = useQuery({
    queryKey: ["library", "home", "requests-stats"],
    enabled: role === "admin",
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/requests/stats");
      if (error || !data) {
        throw new Error("could not load request stats", { cause: error });
      }
      return data;
    },
    retry: false,
  });
  const pending = requests.data?.pending ?? 0;
  const common = { compact };
  return (
    <div id="quick-actions-widget" className="mb-6 md:mb-8">
      <h2 className="mb-3 text-lg font-semibold md:mb-4 md:text-xl">{t("Quick Actions")}</h2>
      <div className="grid grid-cols-2 gap-3 md:grid-cols-3 md:gap-4">
        {role === "guest" ? (
          <>
            <QuickAction
              {...common}
              id="qa-request-movie"
              href="/discover?type=movie"
              icon="hero-film"
              title={t("Request Movie")}
              description={t("Submit a movie request")}
              color="primary"
            />
            <QuickAction
              {...common}
              id="qa-request-tv"
              href="/discover?type=tv_show"
              icon="hero-tv"
              title={t("Request Series")}
              description={t("Submit a series request")}
              color="secondary"
            />
            <QuickAction
              {...common}
              id="qa-my-requests"
              href="/requests"
              icon="hero-queue-list"
              title={t("My Requests")}
              description={t("View your requests")}
              color="accent"
            />
          </>
        ) : (
          <>
            <QuickAction
              {...common}
              id="qa-add-movie"
              href="/discover?type=movie"
              icon="hero-plus"
              title={t("Add Movie")}
              description={t("Search and add movies")}
              color="primary"
            />
            <QuickAction
              {...common}
              id="qa-add-tv"
              href="/discover?type=tv_show"
              icon="hero-plus"
              title={t("Add TV Show")}
              description={t("Search and add series")}
              color="secondary"
            />
            <QuickAction
              {...common}
              id="qa-import"
              href="/import"
              icon="hero-arrow-down-tray"
              title={t("Import Files")}
              description={t("Scan and import media")}
              color="accent"
            />
            {pending > 0 && (
              <QuickAction
                {...common}
                id="qa-pending-requests"
                href="/admin/requests"
                icon="hero-inbox-stack"
                title={t("Pending Requests")}
                description={t.nt(
                  "%{count} request awaiting review",
                  "%{count} requests awaiting review",
                  pending,
                  { count: pending },
                )}
                color="warning"
                badge={pending}
                borderClass="border-2 border-warning"
              />
            )}
          </>
        )}
      </div>
    </div>
  );
}

function RecentlyAddedRail({
  id,
  title,
  entries,
}: {
  id: string;
  title: string;
  entries: Added[];
}) {
  const t = useT();
  if (entries.length === 0) {
    return null;
  }
  return (
    <div id={id} className="mb-6 md:mb-8">
      <div className="mb-3 flex items-center gap-3">
        <h2 className="truncate text-2xl font-bold">{title}</h2>
      </div>
      <PosterRail id={`${id}-items`}>
        {entries.map((entry, index) => {
          const count = entry.new_episode_count;
          const badge =
            entry.type === "tv_show" && typeof count === "number" && count >= 1
              ? t.nt("%{count} new episode", "%{count} new episodes", count)
              : null;
          return (
            <div
              key={entry.id}
              id={`${id}-item-${entry.id}`}
              className={`flex-shrink-0 snap-start ${RAIL_CARD_FLUID}`}
            >
              <div className="group card h-full bg-base-100 shadow-lg transition-shadow duration-200 hover:shadow-xl">
                <DetailLink href={`/media/${entry.id}`}>
                  <PosterFigure
                    src={posterUrl(entry.poster_path, "w342")}
                    alt={entry.title}
                    className="rounded-t-box"
                    loading={index < 6 ? null : "lazy"}
                    overlay={
                      badge && (
                        <span className="badge badge-primary badge-sm absolute right-1 bottom-1 left-1 justify-center truncate">
                          {badge}
                        </span>
                      )
                    }
                  />
                </DetailLink>
                <PosterCardBody title={entry.title} />
              </div>
            </div>
          );
        })}
      </PosterRail>
    </div>
  );
}

function trendingQuery(type: "movie" | "tv_show") {
  return {
    queryKey: ["library", "home", "trending", type],
    queryFn: async (): Promise<Item[]> => {
      const { data, error } = await api.GET("/api/v1/metadata/discover", {
        params: { query: { type, category: "trending", page: "1" } },
      });
      if (error || !data) {
        throw new Error("could not load trending", { cause: error });
      }
      return data.results;
    },
    // A failed lookup is retried with backoff, as a slow relay is; the rail shows its skeleton meanwhile.
    retry: 3,
  };
}

const titleOf = (item: Item) =>
  item.title ?? item.name ?? item.original_title ?? item.original_name ?? "";
const RAIL_LIMIT = 20;
const SLIDE_LIMIT = 5;

// SIMPLIFIED(page:/): the trending rails and the hero list the titles and link to Discover; Elixir's
// cards add the Add/Request buttons, the details and person modals and the hero's rotation and trailers.
function TrendingRail({ type, hero }: { type: "movie" | "tv_show"; hero: Set<string> }) {
  const t = useT();
  const q = useQuery(trendingQuery(type));
  const movie = type === "movie";
  const id = movie ? "trending-movies" : "trending-tv";
  const title = movie ? t("Trending Movies") : t("Trending TV Shows");
  const heading = (
    <div className="mb-3 flex items-center justify-between">
      <h2 className="truncate text-lg font-semibold md:text-xl">{title}</h2>
    </div>
  );
  const items = (q.data ?? []).slice(0, RAIL_LIMIT).filter((i) => !hero.has(i.provider_id));
  return (
    <div id={`${id}-widget`} className="mb-6 md:mb-8">
      {q.isPending || (q.isFetching && q.isError) ? (
        <>
          {heading}
          <PosterCardRailSkeleton id={`${id}-skeleton`} count={RAIL_LIMIT} variant="backdrop" />
        </>
      ) : items.length === 0 ? (
        <>
          {heading}
          <div className="alert alert-info">
            <HeroIcon name="hero-information-circle" className="h-5 w-5" />
            <span>
              {movie
                ? t("No trending movies available at the moment.")
                : t("No trending TV shows available at the moment.")}
            </span>
          </div>
        </>
      ) : (
        <div id={`${id}-rail`}>
          <div className="mb-3 flex items-center justify-between gap-3">
            <h2 className="truncate text-lg font-semibold md:text-xl">{title}</h2>
            <div className="flex-shrink-0">
              <DetailLink href={`/discover?type=${type}`} className="btn btn-ghost btn-sm">
                {t("View All")} <HeroIcon name="hero-arrow-right" className="ml-1 h-4 w-4" />
              </DetailLink>
            </div>
          </div>
          <PosterRail id={`${id}-rail-items`}>
            {items.map((item) => (
              <div
                key={item.provider_id}
                className={`flex-shrink-0 snap-start ${BACKDROP_CARD_FLUID}`}
              >
                <DetailLink
                  href={
                    item.library_item_id
                      ? `/media/${item.library_item_id}`
                      : `/discover?type=${type}`
                  }
                >
                  <div className="card h-full bg-base-100 shadow-lg">
                    <figure className="relative aspect-video overflow-hidden rounded-t-box bg-base-300">
                      {item.backdrop_path && (
                        <img
                          src={backdropUrl(item.backdrop_path, "w780") ?? ""}
                          alt={titleOf(item)}
                          loading="lazy"
                          className="h-full w-full object-cover"
                        />
                      )}
                    </figure>
                    <div className="card-body p-3">
                      <h3 className="line-clamp-2 text-sm font-semibold" title={titleOf(item)}>
                        {titleOf(item)}
                      </h3>
                    </div>
                  </div>
                </DetailLink>
              </div>
            ))}
          </PosterRail>
        </div>
      )}
    </div>
  );
}

const slidesOf = (items: Item[] | undefined) =>
  (items ?? [])
    .filter((i) => typeof i.backdrop_path === "string" && i.backdrop_path !== "")
    .slice(0, SLIDE_LIMIT);

function HeroSide({
  type,
  full,
  label,
  loading,
  slides,
}: {
  type: "movie" | "tv_show";
  full: boolean;
  label: string;
  loading: boolean;
  slides: Item[];
}) {
  const t = useT();
  const side = type === "movie" ? "movie" : "tv";
  const aspect = full ? "aspect-video lg:aspect-[21/9]" : "aspect-video min-[1920px]:aspect-[21/9]";
  if (loading) {
    return (
      <div
        id={`hero-${side}-skeleton`}
        className={`skeleton rounded-box ${aspect} ${full ? "lg:col-span-2" : ""}`}
      />
    );
  }
  const item = slides[0] as Item;
  const rating =
    typeof item.vote_average === "number" && item.vote_average > 0
      ? item.vote_average.toFixed(1)
      : null;
  return (
    <section
      id={`hero-${side}`}
      aria-roledescription="carousel"
      aria-live="off"
      aria-label={label}
      className={`relative overflow-hidden rounded-box bg-base-300 ${aspect} ${full ? "lg:col-span-2" : ""}`}
    >
      <article
        id={`hero-${side}-slide-${item.provider_id}`}
        aria-roledescription="slide"
        aria-label={titleOf(item)}
        className="absolute inset-0"
      >
        <img
          src={backdropUrl(item.backdrop_path) ?? ""}
          alt=""
          loading="eager"
          className="absolute inset-0 h-full w-full object-cover"
        />
        <div className="absolute inset-0 bg-gradient-to-t from-base-300 via-base-300/60 to-transparent" />
        {rating && (
          <span
            data-role="hero-rating"
            className="badge badge-warning badge-sm absolute top-3 right-3 gap-1 font-semibold"
          >
            <HeroIcon name="hero-star-solid" className="h-3 w-3" />
            {rating}
          </span>
        )}
        <div className="absolute inset-x-0 bottom-0 flex flex-col gap-1.5 p-4 md:p-6">
          <span className="badge badge-primary badge-sm font-semibold tracking-wider uppercase">
            {label}
          </span>
          <h3 className="line-clamp-2 text-2xl leading-tight font-bold xl:text-3xl">
            {titleOf(item)}
          </h3>
          {item.year != null && (
            <p data-role="hero-meta" className="text-sm text-base-content/70">
              {item.year}
            </p>
          )}
          <div className="mt-2 flex flex-wrap items-center gap-2">
            <DetailLink
              href={
                item.library_item_id ? `/media/${item.library_item_id}` : `/discover?type=${type}`
              }
              className="btn btn-sm btn-ghost bg-base-100/30 backdrop-blur"
            >
              <HeroIcon name="hero-information-circle" className="h-4 w-4" /> {t("Details")}
            </DetailLink>
          </div>
        </div>
      </article>
    </section>
  );
}

function Hero() {
  const t = useT();
  const movies = useQuery(trendingQuery("movie"));
  const tv = useQuery(trendingQuery("tv_show"));
  const moviesLoading = movies.isPending;
  const tvLoading = tv.isPending;
  const movieSlides = moviesLoading ? [] : slidesOf(movies.data);
  const tvSlides = tvLoading ? [] : slidesOf(tv.data);
  const movieSide = moviesLoading || movieSlides.length > 0;
  const tvSide = tvLoading || tvSlides.length > 0;
  if (!movieSide && !tvSide) {
    return null;
  }
  const single = !(movieSide && tvSide);
  return (
    <div id="hero-widget" className="mb-6 grid grid-cols-1 gap-3 md:mb-8 md:gap-4 lg:grid-cols-2">
      {movieSide && (
        <HeroSide
          type="movie"
          full={single}
          label={t("Trending movies")}
          loading={moviesLoading}
          slides={movieSlides}
        />
      )}
      {tvSide && (
        <HeroSide
          type="tv_show"
          full={single}
          label={t("Trending TV shows")}
          loading={tvLoading}
          slides={tvSlides}
        />
      )}
    </div>
  );
}

/** Provider ids of the titles the hero shows, so the rails skip them (`Hero.rail_items/2`). */
function useHeroIds(widgets: WidgetKey[], type: "movie" | "tv_show"): Set<string> {
  const q = useQuery({ ...trendingQuery(type), enabled: widgets.includes("hero") });
  return widgets.includes("hero") ? new Set(slidesOf(q.data).map((i) => i.provider_id)) : new Set();
}

/**
 * `ActivityComponents.activity_card/1`. The list scrolls past about four rows, so a full
 * season airing on one day does not stretch both tiles.
 */
function EpisodeList({
  id,
  title,
  icon,
  entries,
  showFiles,
}: {
  id: string;
  title: string;
  icon: "clock" | "calendar";
  entries: Entry[];
  showFiles: boolean;
}) {
  const t = useT();
  return (
    <div id={id} className="card bg-base-100 shadow-sm">
      <div className="card-body">
        <h3 className="card-title text-base font-semibold">
          <HeroIcon name={`hero-${icon}`} className="h-5 w-5" /> {title}
        </h3>
        <ul
          id={`${id}-list`}
          className="-mx-2 max-h-80 space-y-2 overflow-y-auto overscroll-contain px-2"
        >
          {entries.map((e) => (
            <li key={e.id} id={`${id}-episode-${e.id}`}>
              <DetailLink
                href={`/media/${e.media_item_id}`}
                className="flex items-start gap-3 rounded p-2 transition-colors hover:bg-base-200 focus-visible:bg-base-200"
              >
                <div className="min-w-0 flex-1">
                  <p className="truncate text-sm font-medium">{e.media_item_title}</p>
                  <p className="text-xs text-base-content/70">
                    {t("S%{season}E%{episode} - %{title}", {
                      season: episodeCode(e).slice(1, 3),
                      episode: episodeCode(e).slice(4),
                      title: e.title ?? "",
                    })}
                  </p>
                  <p className="text-xs text-base-content/50">{shortDate(t, e.air_date)}</p>
                </div>
                {showFiles &&
                  (e.has_files ? (
                    <Icon name="check-circle" className="h-5 w-5 flex-shrink-0 text-success" />
                  ) : (
                    <Icon name="arrow-down-tray" className="h-5 w-5 flex-shrink-0 text-warning" />
                  ))}
              </DetailLink>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}

function Episodes({ home }: { home: Home }) {
  const t = useT();
  if (home.episodes_recent.length === 0 && home.episodes_upcoming.length === 0) {
    return null;
  }
  return (
    <div id="episodes-widget" className="mb-6 md:mb-8">
      <h2 className="mb-3 text-lg font-semibold md:mb-4 md:text-xl">{t("Your Activity")}</h2>
      <div className="grid grid-cols-1 gap-3 md:gap-4 lg:grid-cols-2">
        {home.episodes_recent.length > 0 && (
          <EpisodeList
            id="recent-episodes"
            title={t("Recently Aired")}
            icon="clock"
            entries={home.episodes_recent}
            showFiles
          />
        )}
        {home.episodes_upcoming.length > 0 && (
          <EpisodeList
            id="upcoming-episodes"
            title={t("Coming Soon")}
            icon="calendar"
            entries={home.episodes_upcoming}
            showFiles={false}
          />
        )}
      </div>
    </div>
  );
}

const WIDGET_TEXT = (t: T): Record<WidgetKey, [string, string]> => ({
  hero: [t("Trending hero"), t("Trending movies and TV shows with trailers")],
  library_stats: [t("Library stats"), t("Movies, TV shows, downloads, and storage counters")],
  system_health: [
    t("System health"),
    t("Health status for clients, indexers, media servers, duplicates, and trash"),
  ],
  quick_actions: [t("Quick actions"), t("Shortcuts to add, import, or request media")],
  recently_added: [t("Recently added"), t("Recently added movies and TV shows")],
  shelves: [t("Picked for you"), t("Suggestions from your plugins, such as the Assistant")],
  recently_added_movies: [t("Recently added movies"), t("Recently added movies only")],
  recently_added_tv: [t("Recently added TV shows"), t("Recently added TV shows only")],
  trending_movies: [t("Trending movies"), t("Trending movies rail")],
  trending_tv: [t("Trending TV shows"), t("Trending TV shows rail")],
  regional: [t("In your country"), t("What's in cinemas and on your streaming services")],
  episodes: [t("Your activity"), t("Recently aired and coming soon episodes")],
});

/** `EditHomeComponents.edit_home_modal/1`. */
function EditHomeModal({
  role,
  visible,
  onChange,
  onClose,
}: {
  role: string | undefined;
  visible: WidgetKey[];
  onChange: (keys: WidgetKey[]) => void;
  onClose: () => void;
}) {
  const t = useT();
  const text = WIDGET_TEXT(t);
  const hiddenKeys = hiddenWidgets(role, visible);
  const move = (key: WidgetKey, delta: number) => {
    const i = visible.indexOf(key);
    const j = i + delta;
    if (j < 0 || j >= visible.length) {
      return;
    }
    const next = [...visible];
    next.splice(i, 1);
    next.splice(j, 0, key);
    onChange(next);
  };
  return (
    <dialog
      id="edit-home-modal"
      open
      className="modal modal-open"
      aria-modal="true"
      onCancel={onClose}
    >
      <div className="modal-box">
        <div className="space-y-6">
          <div>
            <h2 className="text-xl font-bold">{t("Customize Home")}</h2>
            <p className="mt-1 text-sm text-base-content/70">
              {t(
                "Choose which sections appear on your dashboard. Drag the handle to reorder them.",
              )}
            </p>
          </div>
          <div className="space-y-2">
            <div id="edit-home-visible" className="space-y-2">
              {visible.map((key) => (
                <div
                  key={key}
                  id={`edit-home-widget-${key}`}
                  data-key={key}
                  className="flex items-center gap-3 rounded-lg border border-base-content/10 bg-base-200/50 p-3"
                >
                  <button
                    id={`edit-home-handle-${key}`}
                    type="button"
                    className="btn btn-ghost btn-xs btn-square shrink-0 cursor-grab touch-none active:cursor-grabbing"
                    aria-label={t("Reorder %{widget}. Use arrow keys to move.", {
                      widget: text[key][0],
                    })}
                    onKeyDown={(e) => {
                      if (e.key === "ArrowUp") {
                        e.preventDefault();
                        move(key, -1);
                      } else if (e.key === "ArrowDown") {
                        e.preventDefault();
                        move(key, 1);
                      }
                    }}
                  >
                    <HeroIcon name="hero-bars-3" className="h-4 w-4" />
                  </button>
                  <label className="flex min-w-0 flex-1 cursor-pointer items-center gap-3">
                    <input
                      type="checkbox"
                      checked
                      onChange={() => onChange(toggle(visible, key))}
                      className="checkbox checkbox-primary checkbox-sm"
                    />
                    <div className="min-w-0">
                      <p className="truncate text-sm font-medium">{text[key][0]}</p>
                      <p className="truncate text-xs text-base-content/60">{text[key][1]}</p>
                    </div>
                  </label>
                </div>
              ))}
            </div>
            {hiddenKeys.length > 0 && (
              <>
                <div className="divider my-4 text-xs text-base-content/50 uppercase">
                  {t("Hidden")}
                </div>
                {hiddenKeys.map((key) => (
                  <div
                    key={key}
                    id={`edit-home-widget-${key}`}
                    className="flex items-center justify-between gap-3 rounded-lg border border-dashed border-base-content/15 bg-base-100 p-3"
                  >
                    <label className="flex min-w-0 flex-1 cursor-pointer items-center gap-3">
                      <input
                        type="checkbox"
                        checked={false}
                        onChange={() => onChange(toggle(visible, key))}
                        className="checkbox checkbox-primary checkbox-sm"
                      />
                      <div className="min-w-0">
                        <p className="truncate text-sm font-medium text-base-content/70">
                          {text[key][0]}
                        </p>
                        <p className="truncate text-xs text-base-content/50">{text[key][1]}</p>
                      </div>
                    </label>
                  </div>
                ))}
              </>
            )}
          </div>
          <div className="flex items-center justify-between border-t border-base-content/10 pt-4">
            <button
              id="reset-home-widgets"
              type="button"
              className="btn btn-ghost btn-sm text-error"
              onClick={() => onChange(defaultKeys(role))}
            >
              {t("Reset to default")}
            </button>
            <button type="button" className="btn btn-primary btn-sm" onClick={onClose}>
              {t("Done")}
            </button>
          </div>
        </div>
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </dialog>
  );
}

function renderWidget(
  key: WidgetKey,
  ctx: {
    home: Home;
    role: string | undefined;
    compact: boolean;
    heroMovies: Set<string>;
    heroTv: Set<string>;
    t: T;
  },
) {
  const { home, role, compact, t } = ctx;
  switch (key) {
    case "hero":
      return <Hero />;
    case "library_stats":
      return <LibraryStats stats={home.stats} admin={role === "admin"} />;
    case "system_health":
      return role === "admin" ? <SystemHealth compact={compact} /> : null;
    case "quick_actions":
      return <QuickActions role={role} compact={compact} />;
    case "recently_added":
      return (
        <RecentlyAddedRail
          id="recently-added-rail"
          title={t("Recently Added")}
          entries={home.recently_added}
        />
      );
    case "recently_added_movies":
      return (
        <RecentlyAddedRail
          id="recently-added-movies-rail"
          title={t("Recently Added Movies")}
          entries={home.recently_added_movies}
        />
      );
    case "recently_added_tv":
      return (
        <RecentlyAddedRail
          id="recently-added-tv-rail"
          title={t("Recently Added TV Shows")}
          entries={home.recently_added_tv}
        />
      );
    case "trending_movies":
      return <TrendingRail type="movie" hero={ctx.heroMovies} />;
    case "trending_tv":
      return <TrendingRail type="tv_show" hero={ctx.heroTv} />;
    case "episodes":
      return <Episodes home={home} />;
    // SIMPLIFIED(page:/): plugin shelves (`Plugins.Shelves`) and the regional rail
    // (`RegionalSources`) are not ported; the widgets stay in the catalog and render nothing.
    case "shelves":
    case "regional":
      return null;
  }
}

/** `/`: the Home dashboard, its widgets in the order of the `home_widgets` preference. */
export function HomePage() {
  const t = useT();
  usePageTitle(t("Home"));
  const queryClient = useQueryClient();
  const me = useMe();
  const home = useQuery(homeQuery);
  const [editing, setEditing] = useState(false);
  const role = me.data?.role;
  const health = useHealthAlerts(atLeast(role, "admin"));
  const prefs = (me.data?.preferences ?? {}) as Record<string, unknown>;
  const stored = prefs.home_widgets;
  const widgets = resolve(role, stored);
  const heroMovies = useHeroIds(widgets, "movie");
  const heroTv = useHeroIds(widgets, "tv_show");
  const data = home.data;

  const save = useMutation({
    mutationFn: async (keys: WidgetKey[]) => {
      const { data: merged, error } = await api.PATCH("/api/v1/accounts/me/preferences", {
        body: { home_widgets: keys },
      });
      if (error || !merged) {
        throw new Error("could not save preferences", { cause: error });
      }
      return merged as Record<string, unknown>;
    },
    onMutate: (keys) => {
      queryClient.setQueryData(["me"], (u: components["schemas"]["User"] | null | undefined) =>
        u ? { ...u, preferences: { ...u.preferences, home_widgets: keys } } : u,
      );
    },
    onSettled: () => void queryClient.invalidateQueries({ queryKey: ["me"] }),
  });

  // SIMPLIFIED(page:/): the banner follows the user's preferences only; Elixir also hides it when the
  // server's ENABLE_PLAYER switch is off, which the SPA cannot read yet.
  const dismiss = useMutation({
    mutationFn: async () => {
      const { error } = await api.PATCH("/api/v1/accounts/me/preferences", {
        body: { player_banner_dismissed: true },
      });
      if (error) {
        throw new Error("could not dismiss the banner", { cause: error });
      }
    },
    onSettled: () => void queryClient.invalidateQueries({ queryKey: ["me"] }),
  });

  return (
    <div>
      <div className="mb-6 flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div>
          <h1 className="text-3xl font-bold">{t("Welcome to Mydia")}</h1>
          <p className="mt-1 text-base-content/70">{t("Your personal media management system")}</p>
        </div>
        <button
          id="edit-home-btn"
          type="button"
          onClick={() => setEditing(true)}
          className="btn btn-ghost btn-sm gap-1.5 self-start md:self-center"
        >
          <HeroIcon name="hero-adjustments-horizontal" className="h-4 w-4" /> {t("Edit Home")}
        </button>
      </div>

      <FatalAlertsCard alerts={health.alerts} now={health.now} />

      {!prefs.hide_player && !prefs.player_banner_dismissed && me.data && (
        <div id="player-cta-banner" className="card mb-6 bg-base-100 shadow-sm md:mb-8">
          <div className="card-body flex-col gap-4 sm:flex-row sm:items-center">
            <a
              href="/player"
              className="group flex min-w-0 flex-1 flex-col gap-4 sm:flex-row sm:items-center"
            >
              <div className="flex h-12 w-12 shrink-0 items-center justify-center rounded-full bg-primary/10">
                <HeroIcon name="hero-play-circle-solid" className="h-6 w-6 text-primary" />
              </div>
              <div className="min-w-0 flex-1">
                <h3 className="font-semibold">{t("Open the Mydia Player")}</h3>
                <p className="text-sm text-base-content/60">
                  {t("Watch your library right here, no separate app needed.")}
                </p>
              </div>
              <span className="btn btn-primary btn-sm shrink-0 self-start transition-shadow group-hover:shadow-md sm:self-center">
                {t("Launch Player")} <HeroIcon name="hero-arrow-right" className="h-4 w-4" />
              </span>
            </a>
            <button
              id="dismiss-player-banner"
              type="button"
              className="btn btn-ghost btn-sm btn-square shrink-0 self-start sm:self-center"
              aria-label={t("Dismiss")}
              onClick={() => dismiss.mutate()}
            >
              <HeroIcon name="hero-x-mark" className="h-4 w-4" />
            </button>
          </div>
        </div>
      )}

      {data && (
        <div id="home-widgets" className="grid grid-cols-1 xl:grid-cols-2 xl:gap-x-4">
          {cells(widgets).map(({ key, span }) => (
            <div
              key={key}
              id={`home-widget-${key}`}
              className={`min-w-0 ${span === "full" ? "xl:col-span-2" : ""}`}
            >
              {renderWidget(key, {
                home: data,
                role,
                compact: span === "half",
                heroMovies,
                heroTv,
                t,
              })}
            </div>
          ))}
        </div>
      )}

      {widgets.length === 0 && (
        <div id="home-empty" className="px-4 py-16 text-center">
          <div className="mx-auto mb-4 flex h-16 w-16 items-center justify-center rounded-full bg-base-200 text-base-content/60">
            <HeroIcon name="hero-squares-plus" className="h-8 w-8" />
          </div>
          <h2 className="mb-2 text-xl font-bold">{t("Your Home is empty")}</h2>
          <p className="mx-auto mb-6 max-w-md text-base-content/70">
            {t(
              "All sections are currently hidden. Choose which widgets to show to customize your dashboard.",
            )}
          </p>
          <button type="button" className="btn btn-primary" onClick={() => setEditing(true)}>
            <HeroIcon name="hero-adjustments-horizontal" className="h-4 w-4" /> {t("Edit Home")}
          </button>
        </div>
      )}

      {data && data.stats.movies === 0 && data.stats.tv_shows === 0 && (
        <div role="note" className="alert alert-info mt-4">
          <HeroIcon name="hero-information-circle" className="h-5 w-5" />
          <div>
            <p className="font-semibold">{t("Getting Started")}</p>
            <p className="text-sm">
              {t("Your media library is empty. Start by adding movies or TV shows.")}{" "}
              <DetailLink href="/discover" className="link font-medium">
                {t("Browse Discover")}
              </DetailLink>
            </p>
          </div>
        </div>
      )}

      {editing && (
        <EditHomeModal
          role={role}
          visible={widgets}
          onChange={(keys) => save.mutate(keys)}
          onClose={() => setEditing(false)}
        />
      )}
    </div>
  );
}
