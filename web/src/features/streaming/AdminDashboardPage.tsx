import { useMutation, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { type ReactNode, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { useT } from "../../i18n";
import { type Flash, FlashBanner } from "../accounts/adminUi";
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
    if (error || !data) throw new Error("could not load the dashboard", { cause: error });
    return data;
  },
  refetchInterval: REFRESH_MS,
};

const statsQuery = (days: number) => ({
  queryKey: [...statsKey, days] as const,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/system/playback-stats", { params: { query: { days } } });
    if (error || !data) throw new Error("could not load the playback stats", { cause: error });
    return data;
  },
  refetchInterval: REFRESH_MS,
});

/** `elapsed_label/1`. */
function elapsed(t: T, iso: string, now = Date.now()): string {
  const diff = Math.floor((now - new Date(iso).getTime()) / 1000);
  if (diff < 60) return t("under a minute");
  if (diff < 3600) return t("%{count}m", { count: Math.floor(diff / 60) });
  if (diff < 86_400) return t("%{count}h", { count: Math.floor(diff / 3600) });
  return t("%{count}d", { count: Math.floor(diff / 86_400) });
}

/** `relative_time/1`. */
function ago(t: T, iso: string, now = Date.now()): string {
  const diff = Math.floor((now - new Date(iso).getTime()) / 1000);
  if (diff < 60) return t("Just now");
  if (diff < 3600) return t("%{count}m ago", { count: Math.floor(diff / 60) });
  if (diff < 86_400) return t("%{count}h ago", { count: Math.floor(diff / 3600) });
  return t("%{count}d ago", { count: Math.floor(diff / 86_400) });
}

/** `format_clock/1`. */
function clock(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined) return "--:--";
  const total = Math.trunc(seconds);
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = String(total % 60).padStart(2, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${s}` : `${m}:${s}`;
}

const plays = (d: DayPlays | undefined) => (d ? d.movies + d.episodes : 0);

function Section({ id, title, count, actions, children }: { id: string; title: string; count?: number; actions?: ReactNode; children: ReactNode }) {
  return (
    <section id={id} aria-labelledby={`${id}-title`} className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 id={`${id}-title`} className="text-lg font-semibold">
          {title}
          {count !== undefined && <span className="badge badge-sm ml-2">{count}</span>}
        </h2>
        {actions}
      </div>
      {children}
    </section>
  );
}

/** `kpi_row/1`. */
function Kpis({ active, days, lastPlayAt }: { active: number; days: DayPlays[]; lastPlayAt: string | null }) {
  const t = useT();
  const stat = days.slice(-STAT_WINDOW);
  const today = plays(stat.at(-1));
  const yesterday = plays(stat.at(-2));
  const week = stat.slice(-7).reduce((n, d) => n + plays(d), 0);
  const prior = stat.slice(-14, -7).reduce((n, d) => n + plays(d), 0);
  const Tile = ({ id, title, value, desc }: { id: string; title: string; value: number; desc?: string | false }) => (
    <div id={id} className="stat rounded-box bg-base-200 shadow-sm">
      <div className="stat-title">{title}</div>
      <div className="stat-value text-2xl">{value}</div>
      {desc && <div className="stat-desc">{desc}</div>}
    </div>
  );
  return (
    <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
      <Tile
        id="kpi-active-streams"
        title={t("Active streams")}
        value={active}
        desc={active === 0 && lastPlayAt !== null && t("Idle for %{duration}", { duration: elapsed(t, lastPlayAt) })}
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
  s === "pending" || s === "transcoding" || s === "ready" || s === "failed" ? t.pt("transcode status", s) : s;

/** `mode_label`: what the stream costs the server. */
function modeLabel(t: T, s: Session): string {
  return s.plan.encode_video ? t.pt("playback mode", "Transcode") : t.pt("playback mode", "Remux");
}

function planLines(t: T, s: Session) {
  const p = s.plan;
  const video = p.video_codec ? (p.encode_video ? p.video_codec : t("%{codec} (copy)", { codec: p.video_codec })) : null;
  const resolution = p.scale_width && p.scale_height ? `${p.scale_width}x${p.scale_height}` : null;
  const audio = p.audio_codec ? (p.encode_audio ? p.audio_codec : t("%{codec} (copy)", { codec: p.audio_codec })) : null;
  return { video, resolution, audio, label: { video: t("Video"), res: t.pt("resolution abbreviation", "Res"), audio: t("Audio") } };
}

function SessionCard({ session }: { session: Session }) {
  const t = useT();
  const { position_seconds: pos, duration_seconds: dur } = session.progress ?? { position_seconds: 0, duration_seconds: null };
  const pct = session.progress && dur && dur > 0 ? Math.min((pos / dur) * 100, 100) : null;
  const mbps = session.plan.bitrate ? (session.plan.bitrate / 1000).toFixed(1) : null;
  const lines = planLines(t, session);
  const user = session.user.username || t("Unknown");
  return (
    <div id={`now-playing-${session.media_file_id}`} className="space-y-2 rounded-box bg-base-200 p-3">
      <div className="flex items-center gap-3">
        <div className="avatar avatar-placeholder">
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
          <span className="badge badge-xs badge-outline">{modeLabel(t, session)}</span>
          {mbps && <span className="font-mono text-xs opacity-60">{t("%{rate} Mbps", { rate: mbps })}</span>}
        </div>
      </div>
      {pct !== null && (
        <>
          <progress className="progress progress-primary h-1 w-full" value={pct} max={100} aria-label={t("Progress")} />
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

/** `PlaysChartComponents.plays_chart/1`: one stacked bar (episodes over movies) per day. */
export function PlaysChart({ days }: { days: DayPlays[] }) {
  const t = useT();
  const W = 600;
  const H = 160;
  const GAP = 2;
  const max = Math.max(1, ...days.map((d) => d.count));
  const ticks = [...new Set([0, Math.ceil(max / 2), max])];
  const slot = days.length ? W / days.length : W;
  const bar = Math.max(slot - Math.min(2, slot / 4), 1);
  const y = (n: number) => (n / max) * H;
  const label = (d: DayPlays) =>
    t("%{label}: %{movies}, %{episodes}", {
      label: d.date,
      movies: t.nt("%{count} movie", "%{count} movies", d.movies),
      episodes: t.nt("%{count} episode", "%{count} episodes", d.episodes),
    });
  return (
    <div id="plays-chart">
      <div className="flex gap-1 pt-2 pr-5">
        <div className="relative h-40 w-8 shrink-0 text-xs text-base-content/60">
          {ticks.map((v) => (
            <span key={v} className="absolute right-0 -translate-y-1/2 leading-none tabular-nums" style={{ top: `${100 - (y(v) / H) * 100}%` }}>
              {v}
            </span>
          ))}
        </div>
        <div className="min-w-0 flex-1">
          <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" className="block h-40 w-full" role="group" aria-label={t("Plays per day")}>
            {ticks.map((v) => (
              <line key={v} x1={0} x2={W} y1={H - y(v)} y2={H - y(v)} className="stroke-base-300" strokeWidth={1} vectorEffect="non-scaling-stroke" />
            ))}
            {days.map((d, i) => {
              const x = i * slot + (slot - bar) / 2;
              const eh = y(d.episodes);
              const mh = y(d.movies);
              const gap = eh > 0 && mh > 0 ? GAP : 0;
              return (
                <g key={d.date} data-testid="plays-bar" data-date={d.date}>
                  {eh > 0 && <rect x={x} y={H - mh - eh} width={bar} height={Math.max(eh - gap / 2, 0)} rx={2} className="fill-primary" />}
                  {mh > 0 && <rect x={x} y={H - mh + gap / 2} width={bar} height={Math.max(mh - gap / 2, 0)} rx={2} className="fill-secondary" />}
                  <rect x={i * slot} y={0} width={slot} height={H} fill="transparent">
                    <title>{label(d)}</title>
                  </rect>
                </g>
              );
            })}
          </svg>
          <div className="mt-1 flex justify-between text-xs text-base-content/60">
            <span>{days[0]?.date}</span>
            <span>{days.at(-1)?.date}</span>
          </div>
        </div>
      </div>
      <div id="plays-chart-legend" className="mt-2 flex flex-wrap gap-3">
        <div className="flex items-center gap-1.5 text-xs">
          <span className="inline-block h-2.5 w-2.5 rounded-sm bg-primary" />
          <span className="opacity-60">{t.pt("tv", "Episodes")}</span>
        </div>
        <div className="flex items-center gap-1.5 text-xs">
          <span className="inline-block h-2.5 w-2.5 rounded-sm bg-secondary" />
          <span className="opacity-60">{t("Movies")}</span>
        </div>
      </div>
    </div>
  );
}

type Activity =
  | { kind: "job"; at: string; job: Job }
  | { kind: "play"; at: string; title: string; user: string };

/** The plays-per-day table view. */
export function PlaysTable({ days }: { days: DayPlays[] }) {
  const t = useT();
  return (
    <div id="plays-table" className="overflow-x-auto rounded-box bg-base-200">
      <table className="table table-sm">
        <thead>
          <tr>
            <th>{t("Date")}</th>
            <th>{t("Movies")}</th>
            <th>{t.pt("tv", "Episodes")}</th>
            <th>{t("Total")}</th>
          </tr>
        </thead>
        <tbody>
          {days.map((d) => (
            <tr key={d.date} data-date={d.date}>
              <td className="font-mono text-xs">{d.date}</td>
              <td>{d.movies}</td>
              <td>{d.episodes}</td>
              <td>{d.count}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

/** `/admin/dashboard` (`AdminDashboardLive.Index`). */
export function AdminDashboardPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const [range, setRange] = useState<number>(DEFAULT_RANGE);
  const [playView, setPlayView] = useState<"chart" | "table">("chart");
  const [flash, setFlash] = useState<Flash | null>(null);
  const dashboard = useQuery(dashboardQuery);
  const stats = useQuery({ ...statsQuery(Math.max(range, STAT_WINDOW)), placeholderData: (p) => p });
  const users = useQuery({
    queryKey: ["admin", "users", "", ""],
    queryFn: async () => (await api.GET("/api/v1/accounts/users", { params: { query: {} } })).data ?? [],
  });

  useEffect(() => {
    document.title = `${t("Dashboard")} · Mydia`;
  }, [t]);

  const cancel = useMutation({
    mutationFn: async (id: string) => {
      const { response } = await api.DELETE("/api/v1/streaming/jobs/{id}", { params: { path: { id } } });
      if (response.status === 404) throw new Error("not found");
      if (!response.ok) throw new Error("failed");
    },
    onSuccess: () => setFlash({ kind: "info", text: t("Transcode job cancelled") }),
    onError: (e) =>
      setFlash({ kind: "error", text: e.message === "not found" ? t("Transcode job not found") : t("An error occurred") }),
    onSettled: () => queryClient.invalidateQueries({ queryKey: dashboardKey }),
  });

  const recentPlays = (stats.data?.recent_plays ?? []).slice(0, 15);
  // Recent plays carry ids only: movies resolve through the library item, an episode has no REST lookup.
  const titles = useQueries({
    queries: recentPlays.map((p) => ({
      queryKey: ["library", "item-title", p.resource_type, p.resource_id] as const,
      queryFn: async (): Promise<string | null> => {
        if (p.resource_type !== "media_item") return null;
        const { data } = await api.GET("/api/v1/library/items/{id}", { params: { path: { id: p.resource_id } } });
        return data?.title ?? null;
      },
      staleTime: Infinity,
    })),
  });
  const names = new Map((users.data ?? []).map((u) => [u.id, u.display_name || u.username || u.email || ""]));

  const sessions = dashboard.data?.sessions ?? [];
  const jobs = dashboard.data?.jobs ?? [];
  const lastPlayAt = recentPlays[0]?.played_at ?? null;
  const allDays = stats.data?.plays_per_day ?? [];

  const activity: Activity[] = [
    ...(dashboard.data?.recent ?? []).map((job): Activity => ({ kind: "job", at: job.updated_at, job })),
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
    <div className="space-y-6">
      <h1 id="admin-page-title" className="text-3xl font-bold">
        {t("Dashboard")}
      </h1>
      <FlashBanner flash={flash} />
      {dashboard.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      <Kpis active={sessions.length} days={allDays} lastPlayAt={lastPlayAt} />

      <Section id="now-playing" title={t("Now Playing")}>
        {sessions.length === 0 ? (
          <p id="now-playing-idle" className="text-sm text-base-content/50">
            {lastPlayAt
              ? t("Nobody is watching. Last played %{elapsed} ago.", { elapsed: elapsed(t, lastPlayAt) })
              : t("Nobody is watching.")}
          </p>
        ) : (
          <div className="grid grid-cols-1 gap-4 lg:grid-cols-2">
            {sessions.map((s) => (
              <SessionCard key={s.id} session={s} />
            ))}
          </div>
        )}
      </Section>

      {jobs.length > 0 && (
        <Section id="background-transcodes" title={t("Background transcodes")} count={jobs.length}>
          <ul aria-label={t("Background transcodes")} className="divide-y divide-base-300 rounded-box bg-base-200">
            {jobs.map((job) => (
              <li key={job.id} id={`transcode-job-${job.id}`} className="flex items-center gap-3 p-3">
                <div className="min-w-0 flex-1">
                  <div className="truncate text-sm font-medium">{job.title ?? job.media_file_id}</div>
                  <div className="text-xs opacity-60">
                    {jobTypeLabel(t)}
                    {job.file_size ? ` · ${formatFileSize(job.file_size)}` : ""}
                  </div>
                </div>
                <span className="badge badge-sm badge-outline">{statusLabel(t, job.status)}</span>
                <button
                  type="button"
                  className="btn btn-ghost btn-xs btn-square text-error"
                  title={t("Cancel transcode")}
                  aria-label={t("Cancel transcode")}
                  disabled={cancel.isPending}
                  onClick={() => cancel.mutate(job.id)}
                >
                  ×
                </button>
              </li>
            ))}
          </ul>
        </Section>
      )}

      <Section
        id="plays"
        title={t.pt("playback", "Plays")}
        actions={
          <div className="flex flex-wrap items-center gap-2">
            <div role="group" aria-label={t("Plays range")} className="join">
              {RANGES.map((d) => (
                <button
                  key={d}
                  type="button"
                  aria-pressed={range === d}
                  className={`btn btn-sm join-item ${range === d ? "btn-active" : ""}`}
                  onClick={() => setRange(d)}
                >
                  {d}d
                </button>
              ))}
            </div>
            <div role="group" aria-label={t("Plays view")} className="join">
              {(
                [
                  ["chart", t("Chart")],
                  ["table", t("Table")],
                ] as const
              ).map(([value, text]) => (
                <button
                  key={value}
                  type="button"
                  aria-pressed={playView === value}
                  className={`btn btn-sm join-item ${playView === value ? "btn-active" : ""}`}
                  onClick={() => setPlayView(value)}
                >
                  {text}
                </button>
              ))}
            </div>
          </div>
        }
      >
        {playView === "table" ? (
          <PlaysTable days={allDays.slice(-range)} />
        ) : (
          <PlaysChart days={allDays.slice(-range)} />
        )}
      </Section>

      <Section id="recent-activity" title={t("Recent Activity")}>
        {activity.length === 0 ? (
          <p className="text-sm text-base-content/50">{t("Nothing has happened yet.")}</p>
        ) : (
          <ul aria-label={t("Recent Activity")} className="divide-y divide-base-300 rounded-box bg-base-200">
            {activity.map((a) =>
              a.kind === "job" ? (
                <li key={`job-${a.job.id}`} className="flex items-center gap-3 p-3">
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-sm font-medium">{a.job.title ?? a.job.media_file_id}</div>
                    <div className="flex items-center gap-1 text-xs opacity-50">
                      <span className="badge badge-xs badge-ghost">{t.pt("download abbreviation", "DL")}</span>
                      <span className={`badge badge-xs ${a.job.status === "failed" ? "badge-error" : "badge-success"}`}>
                        {statusLabel(t, a.job.status)}
                      </span>
                      {a.job.file_size ? <span className="font-mono">{formatFileSize(a.job.file_size)}</span> : null}
                    </div>
                  </div>
                  <span className="whitespace-nowrap text-xs opacity-40">{ago(t, a.at)}</span>
                </li>
              ) : (
                <li key={`play-${a.at}-${a.title}-${a.user}`} className="flex items-center gap-3 p-3">
                  <div className="min-w-0 flex-1">
                    <div className="truncate text-sm font-medium">{a.title}</div>
                    <div className="text-xs opacity-50">{a.user}</div>
                  </div>
                  <span className="whitespace-nowrap text-xs opacity-40">{ago(t, a.at)}</span>
                </li>
              ),
            )}
          </ul>
        )}
      </Section>
    </div>
  );
}
