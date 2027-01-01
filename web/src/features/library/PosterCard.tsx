import { useRouter } from "@tanstack/react-router";
import type { MouseEvent, ReactNode } from "react";
import type { components } from "../../api/schema";
import { posterUrl } from "../../app/media";
import { formatDisplay, useTimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { shortDateUnpadded } from "./dateNames";
import { Icon, type IconName } from "./icons";
import { PosterCardBody, PosterFigure } from "./Rails";
import { SelectionCheckbox, StartSelectionButton, selectOnClick } from "./selection";

export type Row = components["schemas"]["LibraryRow"];
type Availability = components["schemas"]["LibraryAvailability"];
type State = components["schemas"]["LibraryStatus"];
type ShowStatus = components["schemas"]["ShowStatus"];
type T = ReturnType<typeof useT>;

/**
 * `Accounts.PosterFields.@catalog`, in its order, with Elixir's labels, then the fields Elixir
 * lacks (`rating` on). The server accepts the same keys (`POSTER_FIELD_KEYS` in `accounts`).
 */
export const POSTER_FIELDS = [
  "playback",
  "quality",
  "status",
  "category",
  "year",
  "episodes",
  "content_rating",
  "show_status",
  "rating",
  "runtime",
  "genres",
  "size",
  "next_airing",
  "added",
] as const;
export type PosterField = (typeof POSTER_FIELDS)[number];
export const DEFAULT_POSTER_FIELDS: PosterField[] = [
  "playback",
  "quality",
  "status",
  "category",
  "year",
  "episodes",
];

/** `PosterFields.resolve/1`: a list gives its known keys in catalog order; anything else the defaults. */
export function resolvePosterFields(stored: unknown): PosterField[] {
  if (!Array.isArray(stored)) {
    return DEFAULT_POSTER_FIELDS;
  }
  return POSTER_FIELDS.filter((key) => stored.includes(key));
}

export function posterFieldLabel(t: T, key: PosterField): string {
  switch (key) {
    case "playback":
      return t("Watched");
    case "quality":
      return t("Quality");
    case "status":
      return t.pt("poster field", "Status");
    case "category":
      return t("Category");
    case "year":
      return t("Year");
    case "episodes":
      return t("Episodes");
    case "content_rating":
      return t("Age rating");
    case "show_status":
      return t("Show status");
    case "rating":
      return t("Rating");
    case "runtime":
      return t("Runtime");
    case "genres":
      return t("Genres");
    case "size":
      return t("Size on disk");
    case "next_airing":
      return t("Next airing");
    case "added":
      return t("Date added");
  }
}

/** `MydiaWeb.Formatters.format_file_size/1`: binary units, two decimals, Elixir float text. */
export function formatFileSize(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined) {
    return "—";
  }
  const units: [number, string][] = [
    [1024 ** 4, "TB"],
    [1024 ** 3, "GB"],
    [1024 ** 2, "MB"],
    [1024, "KB"],
  ];
  for (const [size, unit] of units) {
    if (bytes >= size) {
      const rounded = String(Math.round((bytes / size) * 100) / 100);
      return `${rounded.includes(".") ? rounded : `${rounded}.0`} ${unit}`;
    }
  }
  return `${bytes} B`;
}

/** Minutes as `2h 15m`, `2h` or `45m`; null when unknown. */
export function formatRuntime(t: T, minutes: number | null | undefined): string | null {
  if (!minutes || minutes <= 0) {
    return null;
  }
  const hours = Math.floor(minutes / 60);
  const mins = minutes % 60;
  if (hours > 0 && mins > 0) {
    return t.pt("runtime", "%{hours}h %{mins}m", { hours, mins });
  }
  if (hours > 0) {
    return t.pt("runtime", "%{hours}h", { hours });
  }
  return t.pt("runtime", "%{mins}m", { mins });
}

/** `DownloadService.parse_resolution_height/1`, enough to rank the listing's resolutions. */
function height(resolution: string): number {
  const p = /(\d{3,4})p/i.exec(resolution);
  if (p) {
    return Number(p[1]);
  }
  if (/4k/i.test(resolution)) {
    return 2160;
  }
  if (/8k/i.test(resolution)) {
    return 4320;
  }
  return 0;
}

/** The card's quality badge: the tallest resolution, ranked by height, not lexically. */
export function qualityBadge(resolutions: string[]): string | null {
  let best: string | null = null;
  for (const r of resolutions) {
    if (best === null || height(r) > height(best)) {
      best = r;
    }
  }
  return best;
}

const STATE_COLOR: Record<State, string> = {
  downloaded: "badge-success",
  downloading: "badge-info",
  missing: "badge-error",
  partial: "badge-warning",
  upcoming: "badge-outline",
  tba: "badge-warning",
};
const STATE_ICON: Record<State, IconName> = {
  downloaded: "check-circle",
  downloading: "arrow-down-tray",
  missing: "exclamation-circle",
  partial: "minus-circle",
  upcoming: "clock",
  tba: "question-mark-circle",
};
const MUTED = "badge-outline border-2 opacity-60";

/** `AvailabilityStatus.color/1`: an unmonitored item keeps its hue, faded. */
function statusColor(s: Availability): string {
  if (s.monitored) {
    return STATE_COLOR[s.state];
  }
  return s.state === "upcoming" ? MUTED : `${STATE_COLOR[s.state]} ${MUTED}`;
}

/** `StatusLabels.availability/1`. */
export function statusLabel(t: T, s: Availability): string {
  const state = {
    downloaded: () => t.pt("download", "Downloaded"),
    downloading: () => t.pt("download", "Downloading"),
    missing: () => t.pt("download", "Missing"),
    partial: () => t.pt("availability", "Partial"),
    upcoming: () => t.pt("availability", "Upcoming"),
    tba: () => t.pt("availability", "TBA"),
  }[s.state]();
  return s.monitored ? state : t.pt("availability", "%{status} · Not monitored", { status: state });
}

export function StatusBadge({
  status,
  size = "xs",
  tip,
  className = "tooltip-right",
}: {
  status: Availability;
  size?: "xs" | "sm";
  /** The tooltip, when it says more than the label. */
  tip?: string;
  className?: string;
}) {
  const t = useT();
  const label = statusLabel(t, status);
  return (
    <span className={`tooltip inline-flex ${className}`} data-tip={tip ?? label}>
      <span
        className={`badge badge-${size} ${statusColor(status)}`}
        role="img"
        aria-label={label}
        data-state={status.state}
      >
        <Icon name={STATE_ICON[status.state]} className="h-3 w-3" />
      </span>
    </span>
  );
}

const CATEGORY_CLASS: Record<string, string> = {
  movie: "badge-primary",
  anime_movie: "badge-secondary",
  cartoon_movie: "badge-accent",
  tv_show: "badge-primary",
  anime_series: "badge-secondary",
  cartoon_series: "badge-accent",
};

export function categoryLabel(t: T, category: string): string {
  switch (category) {
    case "movie":
      return t("Movie");
    case "anime_movie":
    case "anime_series":
      return t("Anime");
    case "cartoon_movie":
    case "cartoon_series":
      return t("Cartoon");
    case "tv_show":
      return t("TV");
    default:
      return t("Unknown");
  }
}

export function CategoryBadge({
  category,
  size = "xs",
  override = false,
}: {
  category: string;
  size?: "xs" | "sm";
  override?: boolean;
}) {
  const t = useT();
  const label = categoryLabel(t, category);
  const title = override
    ? t("%{category} (Manual override)", { category: label })
    : t("%{category} (Auto-detected)", { category: label });
  return (
    <span
      className={`badge badge-${size} inline-flex items-center ${override ? "gap-1" : ""} ${CATEGORY_CLASS[category] ?? "badge-ghost"}`}
      title={title}
    >
      {override && (
        <Icon name="pencil-square" className={size === "xs" ? "h-2.5 w-2.5" : "h-3 w-3"} />
      )}
      {label}
    </span>
  );
}

const SHOW_STATUS_DOT: Record<ShowStatus, string> = {
  continuing: "status-success",
  ended: "bg-base-content/40",
  canceled: "status-error",
  upcoming: "status-info",
};

export function ShowStatusBadge({ status }: { status: ShowStatus }) {
  const t = useT();
  const label = {
    continuing: () => t.pt("show status", "Continuing"),
    ended: () => t.pt("show status", "Ended"),
    canceled: () => t.pt("show status", "Canceled"),
    upcoming: () => t.pt("show status", "Upcoming"),
  }[status]();
  return (
    <span className="badge badge-ghost badge-xs gap-1" data-status={status}>
      <span className={`status ${SHOW_STATUS_DOT[status]}`} />
      {label}
    </span>
  );
}

/** `Messages.format_episode_count/1`: shows only. */
export function episodeCountText(t: T, row: Row): string | null {
  const c = row.episode_count;
  return c
    ? t("%{downloaded}/%{total} episodes", { downloaded: c.downloaded, total: c.expected })
    : null;
}

type Progress = NonNullable<Row["progress"]>;
const percent = (p: Progress) => p.completion_percentage ?? 0;

/** `progress_bar/1`: only between 0 and 90 %. Not gated by the playback field, as in Elixir. */
export function ProgressBar({ progress }: { progress: Progress | null | undefined }) {
  if (!progress || percent(progress) <= 0 || percent(progress) >= 90) {
    return null;
  }
  return (
    <div
      className="absolute right-0 bottom-0 left-0 z-10 h-1 bg-base-300"
      data-testid="progress-bar"
    >
      <div
        className="h-full bg-primary transition-all duration-300"
        style={{ width: `${Math.min(percent(progress), 100)}%` }}
      />
    </div>
  );
}

/** `poster_badges/1`'s playback badge: Continue for a started, unwatched title; Watched once watched. */
export function PlaybackBadge({ progress }: { progress: Progress | null | undefined }) {
  const t = useT();
  if (!progress) {
    return null;
  }
  if (progress.watched) {
    return (
      <span className="badge badge-success badge-sm gap-1 shadow-md">
        <Icon name="check" className="h-3 w-3" /> {t("Watched")}
      </span>
    );
  }
  if (percent(progress) > 0) {
    return <span className="badge badge-primary badge-sm shadow-md">{t("Continue")}</span>;
  }
  return null;
}

/** The list view's progress badge: Watched, else the rounded percentage. */
export function ListProgressBadge({ progress }: { progress: Progress | null | undefined }) {
  const t = useT();
  if (!progress) {
    return null;
  }
  if (progress.watched) {
    return (
      <span className="badge badge-success badge-sm shrink-0 gap-1">
        <Icon name="check" className="h-3 w-3" /> {t("Watched")}
      </span>
    );
  }
  return (
    <span className="badge badge-primary badge-sm shrink-0">{Math.round(percent(progress))}%</span>
  );
}

export const formatYear = (t: T, year: number | null | undefined) =>
  year == null ? t("N/A") : String(year);

/** A client-side link to the detail page; modified clicks keep the browser's behaviour. */
export function DetailLink({
  href,
  className,
  label,
  onActivate,
  children,
  id,
  current,
}: {
  href: string;
  className?: string;
  id?: string;
  /** Marks the link as the current page (`aria-current="page"`). */
  current?: boolean;
  label?: string;
  /** In selection mode a click selects instead of navigating. */
  onActivate?: () => void;
  children: ReactNode;
}) {
  const router = useRouter();
  const onClick = (e: MouseEvent<HTMLAnchorElement>) => {
    if (onActivate) {
      e.preventDefault();
      onActivate();
      return;
    }
    if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) {
      return;
    }
    e.preventDefault();
    void router.navigate({ href });
  };
  return (
    <a
      id={id}
      href={href}
      className={className}
      aria-label={label}
      aria-current={current ? "page" : undefined}
      onClick={onClick}
    >
      {children}
    </a>
  );
}

export function MonitorButton({
  monitored,
  onToggle,
  className,
  iconClass,
}: {
  monitored: boolean;
  onToggle: () => void;
  className: string;
  iconClass: string;
}) {
  const t = useT();
  const label = monitored ? t.pt("monitoring", "Unmonitor") : t.pt("monitoring", "Monitor");
  return (
    <button type="button" className={className} title={label} aria-label={label} onClick={onToggle}>
      <Icon name="bookmark" solid={monitored} className={iconClass} />
    </button>
  );
}

/** When the title's newest content arrived, as a date in the user's time zone. */
function AddedDate({ iso }: { iso: string }) {
  const t = useT();
  const display = useTimeDisplay();
  return <span>{t("Added %{date}", { date: formatDisplay(iso, "date", display) })}</span>;
}

/** The card's optional facts Elixir's posters lack; a fact the title does not have is left out. */
function PosterFacts({ row, show }: { row: Row; show: (key: PosterField) => boolean }) {
  const t = useT();
  const rating = show("rating") && row.vote_average ? row.vote_average.toFixed(1) : null;
  const runtime = show("runtime") ? formatRuntime(t, row.runtime) : null;
  const size = show("size") && row.total_size > 0 ? formatFileSize(row.total_size) : null;
  const genres = show("genres") ? row.genres.join(", ") : "";
  const nextAiring = show("next_airing") ? row.next_air_date : null;
  const added = show("added");
  if (!(rating || runtime || size || genres || nextAiring || added)) {
    return null;
  }
  return (
    <div className="flex min-w-0 flex-col gap-0.5 text-xs text-base-content/70">
      {(rating || runtime || size) && (
        <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5 whitespace-nowrap">
          {rating && (
            <span className="inline-flex items-center gap-0.5" title={t("Rating")}>
              <Icon name="star" solid className="h-3 w-3 text-warning" />
              {rating}
            </span>
          )}
          {runtime && <span title={t("Runtime")}>{runtime}</span>}
          {size && <span title={t("Size on disk")}>{size}</span>}
        </div>
      )}
      {genres && (
        <span className="truncate" title={genres}>
          {genres}
        </span>
      )}
      {nextAiring && <span>{t("Airs %{date}", { date: shortDateUnpadded(t, nextAiring) })}</span>}
      {added && <AddedDate iso={row.added_at} />}
    </div>
  );
}

export type CardProps = {
  row: Row;
  href: string;
  fields: PosterField[];
  canEdit: boolean;
  selecting: boolean;
  selected: boolean;
  /** Starts selection mode with this item selected. */
  onStartSelect: () => void;
  onToggleSelect: () => void;
  onToggleMonitored: () => void;
};

/** One grid card (`index.html.heex`'s grid card view). */
export function PosterCard({
  row,
  href,
  fields,
  canEdit,
  selecting,
  selected,
  onStartSelect,
  onToggleSelect,
  onToggleMonitored,
}: CardProps) {
  const t = useT();
  const show = (key: PosterField) => fields.includes(key);
  const quality = show("quality") ? qualityBadge(row.resolutions) : null;
  const p = row.progress;
  const playback = show("playback") && !!p && (p.watched || (p.completion_percentage ?? 0) > 0);
  const episodes = show("episodes") ? episodeCountText(t, row) : null;
  const showStatus = show("show_status") ? row.show_status : null;
  // Playback and quality sit on the poster itself; every other field is below the title.
  const meta = fields.some((key) => key !== "playback" && key !== "quality");
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents: a larger target for the card's checkbox, which takes the keyboard
    <li
      id={`grid-item-${row.id}`}
      className={`group relative h-full ${selecting ? "cursor-pointer" : ""}`}
      data-selected={selected ? "true" : "false"}
      onClick={selectOnClick(selecting, onToggleSelect)}
    >
      {canEdit && !selecting && (
        <MonitorButton
          monitored={!!row.monitored}
          onToggle={onToggleMonitored}
          className="absolute top-2 left-2 z-10 rounded-lg p-1 transition-all duration-200 hover:scale-110 hover:bg-base-200 active:scale-95"
          iconClass={row.monitored ? "h-5 w-5 text-primary" : "h-5 w-5 opacity-60"}
        />
      )}
      <div
        className={`card h-full bg-base-100 shadow-lg transition-shadow duration-200 hover:shadow-xl ${selected ? "ring-2 ring-primary" : ""}`}
      >
        <div className="relative">
          <DetailLink
            href={href}
            label={row.title}
            onActivate={selecting ? onToggleSelect : undefined}
          >
            <PosterFigure
              src={posterUrl(row.poster_path)}
              alt=""
              className="rounded-t-box"
              overlay={
                !selecting && (
                  <>
                    <ProgressBar progress={row.progress} />
                    {(playback || quality) && (
                      <div className="absolute top-2 right-2 z-10 flex flex-col items-end gap-1">
                        {playback && <PlaybackBadge progress={row.progress} />}
                        {quality && <span className="badge badge-primary badge-sm">{quality}</span>}
                      </div>
                    )}
                  </>
                )
              }
            />
          </DetailLink>
          {selecting && (
            <SelectionCheckbox
              title={row.title}
              variant="card"
              checked={selected}
              onChange={onToggleSelect}
              className="absolute! bottom-2 left-2 z-20"
            />
          )}
          {canEdit && !selecting && (
            <StartSelectionButton
              title={row.title}
              className="absolute bottom-2 left-2 z-20"
              onClick={onStartSelect}
            />
          )}
        </div>
        <PosterCardBody
          title={row.title}
          meta={
            meta && (
              <div className="flex min-w-0 flex-col gap-1 overflow-hidden">
                <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
                  <div className="flex min-w-0 flex-wrap items-center gap-1">
                    {show("status") && <StatusBadge status={row.status} />}
                    {show("category") && row.category && (
                      <CategoryBadge category={row.category} override={row.category_override} />
                    )}
                  </div>
                  <div className="flex min-w-0 flex-wrap items-center gap-1">
                    {show("content_rating") && row.content_rating && (
                      <span className="badge badge-outline badge-xs font-mono">
                        {row.content_rating}
                      </span>
                    )}
                    {show("year") && (
                      <span className="shrink-0 text-xs whitespace-nowrap text-base-content/70">
                        {formatYear(t, row.year)}
                      </span>
                    )}
                  </div>
                </div>
                {(episodes || showStatus) && (
                  <div className="flex flex-wrap items-center gap-x-1 gap-y-0.5 text-xs text-base-content/70">
                    {episodes && <span className="whitespace-nowrap">{episodes}</span>}
                    {showStatus && <ShowStatusBadge status={showStatus} />}
                  </div>
                )}
                <PosterFacts row={row} show={show} />
              </div>
            )
          }
        />
      </div>
    </li>
  );
}
