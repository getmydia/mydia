import { useMutation, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { useT } from "../../i18n";
import { type Flash, FlashBanner } from "../accounts/adminUi";
import { AdminPage } from "../system/admin/AdminPage";
import { Hero, type HeroName } from "../system/admin/Hero";
import {
  AdminList,
  AdminRow,
  AdminSection,
  RowAction,
  RowActions,
  SegmentedControl,
} from "../system/admin/kit";
import { formatFileSize } from "../system/StatusPage";

type T = ReturnType<typeof useT>;
type Session = components["schemas"]["SessionView"];
type Job = components["schemas"]["JobView"];
type DayPlays = components["schemas"]["DayPlays"];

const dashboardKey = ["streaming", "dashboard"] as const;
const statsKey = ["system", "playback-stats"] as const;

registerEventInvalidations("streaming.session_started", [[...dashboardKey]]);
registerEventInvalidations("streaming.session_updated", [[...dashboardKey]]);
registerEventInvalidations("streaming.session_ended", [[...dashboardKey]]);
registerEventInvalidations("streaming.job_updated", [[...dashboardKey]]);

/** `@history_refresh`: the day buckets and the dashboard refetch every 60 s. */
const REFRESH_MS = 60_000;
/** `@stat_window`: the tiles compare this week with the one before. */
const STAT_WINDOW = 14;
const RANGES = [7, 30, 90] as const;
const DEFAULT_RANGE = 30;

const dashboardQuery = {
  queryKey: dashboardKey,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/streaming/dashboard");
    if (error || !data) {
      throw new Error("could not load the dashboard", { cause: error });
    }
    return data;
  },
  refetchInterval: REFRESH_MS,
};

const statsQuery = (days: number) => ({
  queryKey: [...statsKey, days] as const,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/system/playback-stats", {
      params: { query: { days } },
    });
    if (error || !data) {
      throw new Error("could not load the playback stats", { cause: error });
    }
    return data;
  },
  refetchInterval: REFRESH_MS,
});

/** `elapsed_label/1`. */
function elapsed(t: T, iso: string, now = Date.now()): string {
  const diff = Math.floor((now - new Date(iso).getTime()) / 1000);
  if (diff < 60) {
    return t("under a minute");
  }
  if (diff < 3600) {
    return t("%{count}m", { count: Math.floor(diff / 60) });
  }
  if (diff < 86_400) {
    return t("%{count}h", { count: Math.floor(diff / 3600) });
  }
  return t("%{count}d", { count: Math.floor(diff / 86_400) });
}

/** `relative_time/1`. */
function ago(t: T, iso: string, now = Date.now()): string {
  const diff = Math.floor((now - new Date(iso).getTime()) / 1000);
  if (diff < 60) {
    return t("Just now");
  }
  if (diff < 3600) {
    return t("%{count}m ago", { count: Math.floor(diff / 60) });
  }
  if (diff < 86_400) {
    return t("%{count}h ago", { count: Math.floor(diff / 3600) });
  }
  return t("%{count}d ago", { count: Math.floor(diff / 86_400) });
}

/** `format_clock/1`. */
function clock(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined) {
    return "--:--";
  }
  const total = Math.trunc(seconds);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = String(total % 60).padStart(2, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${s}` : `${m}:${s}`;
}

const plays = (d: DayPlays | undefined) => (d ? d.movies + d.episodes : 0);

/** `dash_section/1`: an admin section that collapses to one line when it has nothing to show. */
function DashSection({
  id,
  title,
  icon,
  empty,
  children,
}: {
  id: string;
  title: string;
  icon: HeroName;
  /** The one line shown instead of the body; null when there is a body. */
  empty: string | null;
  children: ReactNode;
}) {
  return (
    <AdminSection id={id} title={title} icon={icon}>
      {empty !== null ? (
        <p id={`${id}-idle`} className="flex items-center gap-2 text-sm text-base-content/50">
          <Hero name={icon} className="w-4 h-4 opacity-40" />
          {empty}
        </p>
      ) : (
        <div>{children}</div>
      )}
    </AdminSection>
  );
}

/** One stat tile of `kpi_row/1`. */
function Tile({
  id,
  title,
  value,
  desc,
}: {
  id: string;
  title: string;
  value: number;
  desc?: string | false;
}) {
  return (
    <div id={id} className="stat rounded-box bg-base-200 shadow-sm">
      <div className="stat-title">{title}</div>
      <div className="stat-value text-2xl">{value}</div>
      {desc && <div className="stat-desc">{desc}</div>}
    </div>
  );
}

/** `kpi_row/1`. */
function Kpis({
  active,
  days,
  lastPlayAt,
}: {
  active: number;
  days: DayPlays[];
  lastPlayAt: string | null;
}) {
  const t = useT();
  const stat = days.slice(-STAT_WINDOW);
  const today = plays(stat.at(-1));
  const yesterday = plays(stat.at(-2));
  const week = stat.slice(-7).reduce((n, d) => n + plays(d), 0);
  const prior = stat.slice(-14, -7).reduce((n, d) => n + plays(d), 0);
  return (
    <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
      <Tile
        id="kpi-active-streams"
        title={t("Active streams")}
        value={active}
        desc={
          active === 0 &&
          lastPlayAt !== null &&
          t("Idle for %{duration}", { duration: elapsed(t, lastPlayAt) })
        }
      />
      <Tile
        id="kpi-plays-today"
        title={t("Plays today")}
        value={today}
        desc={(today > 0 || yesterday > 0) && t("%{count} yesterday", { count: yesterday })}
      />
      <Tile
        id="kpi-plays-week"
        title={t("Plays this week")}
        value={week}
        desc={(week > 0 || prior > 0) && t("%{count} the week before", { count: prior })}
      />
    </div>
  );
}

const jobTypeLabel = (t: T) => t.pt("transcode type", "Download");
const statusLabel = (t: T, s: string) =>
  s === "pending" || s === "transcoding" || s === "ready" || s === "failed"
    ? t.pt("transcode status", s)
    : s;

/** `mode_label`: what the stream costs the server; a direct play has no plan. */
function modeLabel(t: T, s: Session): string {
  if (s.mode === "direct" || !s.plan) {
    return t.pt("playback mode", "Direct Play");
  }
  return s.plan.encode_video ? t.pt("playback mode", "Transcode") : t.pt("playback mode", "Remux");
}

/** `mode_class/1`: direct play is green, a copy blue, an encode warning. */
function modeClass(s: Session): string {
  if (s.mode === "direct" || !s.plan) {
    return "badge-success";
  }
  return s.plan.encode_video ? "badge-warning" : "badge-info";
}

function planLines(t: T, s: Session) {
  const p = s.plan;
  const label = {
    video: t("Video"),
    res: t.pt("resolution abbreviation", "Res"),
    audio: t("Audio"),
  };
  if (!p) {
    return { video: null, resolution: null, audio: null, label };
  }
  const video = p.video_codec
    ? p.encode_video
      ? p.video_codec
      : t("%{codec} (copy)", { codec: p.video_codec })
    : null;
  const resolution = p.scale_width && p.scale_height ? `${p.scale_width}x${p.scale_height}` : null;
  const audio = p.audio_codec
    ? p.encode_audio
      ? p.audio_codec
      : t("%{codec} (copy)", { codec: p.audio_codec })
    : null;
  return { video, resolution, audio, label };
}

function SessionCard({ session }: { session: Session }) {
  const t = useT();
  const { position_seconds: pos, duration_seconds: dur } = session.progress ?? {
    position_seconds: 0,
    duration_seconds: null,
  };
  const pct = session.progress && dur && dur > 0 ? Math.min((pos / dur) * 100, 100) : null;
  const mbps = session.plan?.bitrate ? (session.plan.bitrate / 1000).toFixed(1) : null;
  const lines = planLines(t, session);
  const user = session.user.username || t("Unknown");
  return (
    <div
      id={`now-playing-${session.media_file_id}`}
      className="space-y-2 rounded-box bg-base-200 p-3"
    >
      <div className="flex items-center gap-3">
        <div className="avatar placeholder">
          <div className="w-10 rounded-full bg-neutral text-neutral-content">
            <span className="text-sm uppercase">{user.slice(0, 2)}</span>
          </div>
        </div>
        <div className="min-w-0 flex-1">
          <div className="truncate text-sm font-medium" title={session.title}>
            {session.title}
          </div>
          <div className="truncate text-xs opacity-60">{session.episode ?? t("Movie")}</div>
          <div className="truncate text-xs opacity-60">{user}</div>
        </div>
        <div className="flex flex-col items-end gap-1">
          <span className={`badge badge-xs badge-outline ${modeClass(session)}`}>
            {modeLabel(t, session)}
          </span>
          {mbps && (
            <span className="font-mono text-xs opacity-60">
              {t("%{rate} Mbps", { rate: mbps })}
            </span>
          )}
        </div>
      </div>
      {pct !== null && (
        <>
          <progress
            className="progress progress-primary h-1 w-full"
            value={pct}
            max={100}
            aria-label={t("Progress")}
          />
          <div className="flex justify-between font-mono text-xs opacity-60">
            <span>{clock(pos)}</span>
            <span>{clock(dur)}</span>
          </div>
        </>
      )}
      {(lines.video || lines.resolution || lines.audio) && (
        <div className="space-y-0.5 font-mono text-xs opacity-60">
          {lines.video && (
            <div>
              <span className="opacity-60">{lines.label.video}</span> {lines.video}
            </div>
          )}
          {lines.resolution && (
            <div>
              <span className="opacity-60">{lines.label.res}</span> {lines.resolution}
            </div>
          )}
          {lines.audio && (
            <div>
              <span className="opacity-60">{lines.label.audio}</span> {lines.audio}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** `Calendar.strftime(date, "%b %d")` for a `YYYY-MM-DD` date. */
const dayLabel = (date: string) => `${MONTHS[Number(date.slice(5, 7)) - 1]} ${date.slice(8, 10)}`;

const CHART_W = 600;
const CHART_H = 160;
const STACK_GAP = 2;
const X_TICK_COUNT = 5;
const round2 = (n: number) => Math.round(n * 100) / 100;

/** `PlaysChartComponents.plays_chart/1` over `ChartGeometry`: one stacked bar (episodes under movies) per day. */
export function PlaysChart({
  days,
  range,
  onRange,
}: {
  days: DayPlays[];
  range: number;
  onRange: (days: number) => void;
}) {
  const t = useT();
  const peak = Math.max(1, ...days.map((d) => d.count));
  const slot = days.length ? CHART_W / days.length : CHART_W;
  const barWidth = slot * 0.7;
  const columns = days.map((day, index) => {
    const episodesHeight = (day.episodes / peak) * CHART_H;
    const moviesHeight = (day.movies / peak) * CHART_H;
    return {
      day,
      label: dayLabel(day.date),
      x: index * slot + (slot - barWidth) / 2,
      episodes: { y: CHART_H - episodesHeight, height: episodesHeight },
      movies: { y: CHART_H - episodesHeight - moviesHeight, height: moviesHeight },
    };
  });
  const yTicks = days.length
    ? [...new Set([0, Math.floor((peak + 1) / 2), peak])].map((value) => ({
        value,
        y: round2(CHART_H - (value / peak) * CHART_H),
      }))
    : [];
  const stride = Math.max(Math.floor((days.length - 1) / (X_TICK_COUNT - 1)), 1);
  const xTicks: { label: string; x: number }[] = [];
  for (const [i, day] of days.entries()) {
    if (i % stride === 0) {
      xTicks.push({ label: dayLabel(day.date), x: round2(i * slot + slot / 2) });
    }
  }
  return (
    <AdminSection
      id="plays"
      title={t.pt("playback", "Plays")}
      icon="chart-bar"
      actions={
        <SegmentedControl
          id="plays-range"
          value={String(range)}
          label={t("Plays range")}
          options={RANGES.map((d) => ({ value: String(d), label: `${d}d` }))}
          onChange={(value) => onRange(Number(value))}
        />
      }
    >
      <div id="plays-chart">
        <div className="flex gap-1 pt-2 pr-5">
          <div
            id="plays-chart-y-axis"
            className="relative w-8 h-40 shrink-0 text-xs text-base-content/60"
          >
            {yTicks.map((tick) => (
              <span
                key={tick.value}
                className="absolute right-0 -translate-y-1/2 tabular-nums leading-none"
                style={{ top: `${(tick.y / CHART_H) * 100}%` }}
              >
                {tick.value}
              </span>
            ))}
          </div>
          <div className="min-w-0 flex-1">
            {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
            <svg
              viewBox={`0 0 ${CHART_W} ${CHART_H}`}
              preserveAspectRatio="none"
              className="block w-full h-40"
              role="group"
              aria-label={t("Plays per day")}
            >
              {yTicks.map((tick) => (
                <line
                  key={tick.value}
                  x1="0"
                  y1={tick.y}
                  x2={CHART_W}
                  y2={tick.y}
                  className="stroke-base-300"
                  strokeWidth="1"
                  vectorEffect="non-scaling-stroke"
                />
              ))}
              {columns.map((col) => {
                const gap = col.episodes.height > 0 && col.movies.height > 0 ? STACK_GAP : 0;
                return (
                  <g key={col.day.date} data-testid="plays-bar" data-date={col.day.date}>
                    {col.episodes.height > 0 && (
                      <rect
                        x={col.x}
                        y={col.episodes.y}
                        width={barWidth}
                        height={Math.max(col.episodes.height - gap / 2, 0)}
                        className="fill-primary"
                      />
                    )}
                    {col.movies.height > 0 && (
                      <rect
                        x={col.x}
                        y={col.movies.y + gap / 2}
                        width={barWidth}
                        height={Math.max(col.movies.height - gap / 2, 0)}
                        className="fill-secondary"
                      />
                    )}
                    <rect x={col.x} y="0" width={barWidth} height={CHART_H} fill="transparent">
                      <title>
                        {t("%{label}: %{movies}, %{episodes}", {
                          label: col.label,
                          movies: t.nt("%{count} movie", "%{count} movies", col.day.movies),
                          episodes: t.nt("%{count} episode", "%{count} episodes", col.day.episodes),
                        })}
                      </title>
                    </rect>
                  </g>
                );
              })}
            </svg>
            <div id="plays-chart-x-axis" className="relative h-6 text-xs text-base-content/60">
              {xTicks.map((tick, index) => (
                <span
                  key={tick.label}
                  className={`absolute top-1 -translate-x-1/2 whitespace-nowrap leading-none ${index % 2 === 1 ? "max-sm:hidden" : ""}`}
                  style={{ left: `${(tick.x / CHART_W) * 100}%` }}
                >
                  {tick.label}
                </span>
              ))}
            </div>
          </div>
        </div>
        <div id="plays-chart-legend" className="flex flex-wrap gap-3 mt-2">
          <div className="flex items-center gap-1.5 text-xs text-base-content">
            <span className="inline-block w-2.5 h-2.5 rounded-sm bg-primary" />
            <span className="opacity-60">{t.pt("tv", "Episodes")}</span>
          </div>
          <div className="flex items-center gap-1.5 text-xs text-base-content">
            <span className="inline-block w-2.5 h-2.5 rounded-sm bg-secondary" />
            <span className="opacity-60">{t("Movies")}</span>
          </div>
        </div>
      </div>
    </AdminSection>
  );
}

type Activity =
  { kind: "job"; at: string; job: Job } | { kind: "play"; at: string; title: string; user: string };

/** `/admin/dashboard` (`AdminDashboardLive.Index`). */
export function AdminDashboardPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [range, setRange] = useState<number>(DEFAULT_RANGE);
  const [flash, setFlash] = useState<Flash | null>(null);
  const dashboard = useQuery(dashboardQuery);
  const stats = useQuery({
    ...statsQuery(Math.max(range, STAT_WINDOW)),
    placeholderData: (p) => p,
  });
  const users = useQuery({
    queryKey: ["admin", "users", "", ""],
    queryFn: async () =>
      (await api.GET("/api/v1/accounts/users", { params: { query: {} } })).data ?? [],
  });

  useEffect(() => {
    document.title = `${t("Dashboard")} · Mydia`;
  }, [t]);

  const cancel = useMutation({
    mutationFn: async (id: string) => {
      const { response } = await api.DELETE("/api/v1/streaming/jobs/{id}", {
        params: { path: { id } },
      });
      if (response.status === 404) {
        throw new Error("not found");
      }
      if (!response.ok) {
        throw new Error("failed");
      }
    },
    onSuccess: () => setFlash({ kind: "info", text: t("Transcode job cancelled") }),
    onError: (e) =>
      setFlash({
        kind: "error",
        text: e.message === "not found" ? t("Transcode job not found") : t("An error occurred"),
      }),
    onSettled: () => queryClient.invalidateQueries({ queryKey: dashboardKey }),
  });

  const recentPlays = (stats.data?.recent_plays ?? []).slice(0, 15);
  // Recent plays carry ids only: movies resolve through the library item, an episode has no REST lookup.
  const titles = useQueries({
    queries: recentPlays.map((p) => ({
      queryKey: ["library", "item-title", p.resource_type, p.resource_id] as const,
      queryFn: async (): Promise<string | null> => {
        if (p.resource_type !== "media_item") {
          return null;
        }
        const { data } = await api.GET("/api/v1/library/items/{id}", {
          params: { path: { id: p.resource_id } },
        });
        return data?.title ?? null;
      },
      staleTime: Infinity,
    })),
  });
  const names = new Map(
    (users.data ?? []).map((u) => [u.id, u.display_name || u.username || u.email || ""]),
  );

  const sessions = dashboard.data?.sessions ?? [];
  const jobs = dashboard.data?.jobs ?? [];
  const lastPlayAt = recentPlays[0]?.played_at ?? null;
  const allDays = stats.data?.plays_per_day ?? [];

  const activity: Activity[] = [
    ...(dashboard.data?.recent ?? []).map(
      (job): Activity => ({ kind: "job", at: job.updated_at, job }),
    ),
    ...recentPlays.map(
      (p, i): Activity => ({
        kind: "play",
        at: p.played_at,
        title: titles[i]?.data ?? (p.resource_type === "episode" ? t("Episode") : t("Movie")),
        user: (p.user_id && names.get(p.user_id)) || "",
      }),
    ),
  ]
    .sort((a, b) => b.at.localeCompare(a.at))
    .slice(0, 20);

  return (
    <AdminPage page="dashboard">
      <FlashBanner flash={flash} />
      {dashboard.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      <Kpis active={sessions.length} days={allDays} lastPlayAt={lastPlayAt} />

      <DashSection
        id="now-playing"
        title={t("Now Playing")}
        icon="play-circle"
        empty={
          sessions.length > 0
            ? null
            : lastPlayAt
              ? t("Nobody is watching. Last played %{elapsed} ago.", {
                  elapsed: elapsed(t, lastPlayAt),
                })
              : t("Nobody is watching.")
        }
      >
        <div className="grid grid-cols-1 lg:grid-cols-2 gap-4">
          {sessions.map((s) => (
            <SessionCard key={s.id} session={s} />
          ))}
        </div>
      </DashSection>

      {jobs.length > 0 && (
        <AdminSection
          id="background-transcodes"
          title={t("Background transcodes")}
          icon="cog-6-tooth"
          count={jobs.length}
        >
          <AdminList
            id="background-transcodes-list"
            items={jobs}
            empty={t("No background transcodes.")}
            row={(job) => (
              <AdminRow
                key={job.id}
                id={`transcode-job-${job.id}`}
                title={job.title ?? job.media_file_id}
                descriptor={
                  <>
                    {jobTypeLabel(t)}
                    {job.file_size ? ` · ${formatFileSize(job.file_size)}` : ""}
                  </>
                }
                badges={
                  <span className="badge badge-sm badge-outline">{statusLabel(t, job.status)}</span>
                }
                actions={
                  <RowActions>
                    <RowAction
                      icon="x-mark"
                      title={t("Cancel transcode")}
                      destructive
                      disabled={cancel.isPending}
                      onClick={() => cancel.mutate(job.id)}
                    />
                  </RowActions>
                }
              />
            )}
          />
        </AdminSection>
      )}

      <PlaysChart days={allDays.slice(-range)} range={range} onRange={setRange} />

      <DashSection
        id="recent-activity"
        title={t("Recent Activity")}
        icon="clock"
        empty={activity.length === 0 ? t("Nothing has happened yet.") : null}
      >
        <div className="bg-base-200 rounded-box divide-y divide-base-300">
          {activity.map((a) =>
            a.kind === "job" ? (
              <RecentJob key={`job-${a.job.id}`} job={a.job} />
            ) : (
              <RecentWatch
                key={`play-${a.at}-${a.title}-${a.user}`}
                title={a.title}
                user={a.user}
                at={a.at}
              />
            ),
          )}
        </div>
      </DashSection>
    </AdminPage>
  );
}

const ROW = "p-3 flex items-center gap-3 hover:bg-base-200/50 transition-colors";

/** `job_status_tone/1`: the icon, its colour and the badge of a transcode job's status. */
function jobTone(status: string): { icon: HeroName; text: string; badge: string } {
  if (status === "ready") {
    return { icon: "check-circle", text: "text-success", badge: "badge-success" };
  }
  if (status === "failed") {
    return { icon: "x-circle", text: "text-error", badge: "badge-error" };
  }
  return { icon: "arrow-path", text: "text-info", badge: "badge-info" };
}

/** `recent_job_card/1`. */
function RecentJob({ job }: { job: Job }) {
  const t = useT();
  const queryClient = useQueryClient();
  const tone = jobTone(job.status);
  const title = job.title ?? job.media_file_id;
  const label =
    job.status === "ready" || job.status === "failed" ? t("Delete") : t("Cancel transcode");
  const remove = useMutation({
    mutationFn: async () => {
      const { response } = await api.DELETE("/api/v1/streaming/jobs/{id}", {
        params: { path: { id: job.id } },
      });
      if (!response.ok && response.status !== 404) {
        throw new Error("failed");
      }
    },
    onSettled: () => queryClient.invalidateQueries({ queryKey: dashboardKey }),
  });
  return (
    <div className={ROW}>
      <div
        className={`flex-shrink-0 w-6 h-6 flex items-center justify-center rounded-full ${tone.text}`}
      >
        <Hero name={tone.icon} className="w-5 h-5" />
      </div>
      <div className="flex-1 min-w-0">
        <div className="text-sm font-medium truncate" title={title}>
          {title}
        </div>
        <div className="text-xs opacity-50 flex items-center gap-1">
          <span className="badge badge-xs badge-ghost">{t.pt("download abbreviation", "DL")}</span>
          <span className={`badge badge-xs ${tone.badge}`}>{statusLabel(t, job.status)}</span>
          {job.file_size ? (
            <span className="font-mono">{formatFileSize(job.file_size)}</span>
          ) : null}
        </div>
      </div>
      <div className="flex items-center gap-1">
        <span className="text-xs opacity-40 whitespace-nowrap">{ago(t, job.updated_at)}</span>
        <button
          type="button"
          className="btn btn-ghost btn-xs btn-square text-error"
          title={label}
          aria-label={label}
          onClick={() => {
            if (job.status === "ready" && !window.confirm(t("Delete this file?"))) {
              return;
            }
            remove.mutate();
          }}
        >
          <Hero name="x-mark" className="w-3 h-3" />
        </button>
      </div>
    </div>
  );
}

/** `recent_watch_card/1`. */
function RecentWatch({ title, user, at }: { title: string; user: string; at: string }) {
  const t = useT();
  return (
    <div className={ROW}>
      <div className="avatar placeholder">
        <div className="bg-base-300 text-base-content rounded-full w-8">
          <span className="text-xs">{user.slice(0, 1).toUpperCase()}</span>
        </div>
      </div>
      <div className="flex-1 min-w-0">
        <div className="text-sm font-medium truncate" title={title}>
          {title}
        </div>
        <div className="text-xs opacity-50 flex items-center gap-1">
          <span>{user}</span>
        </div>
      </div>
      <div className="text-xs opacity-40 whitespace-nowrap">{ago(t, at)}</div>
    </div>
  );
}
