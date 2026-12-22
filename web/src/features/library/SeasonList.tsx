import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { useState } from "react";
import type { components } from "../../api/schema";
import { stillUrl } from "../../app/media";
import { getLocale, useT } from "../../i18n";
import { CopyStreamLink } from "../streaming/CopyStreamLink";
import { progressQuery } from "../streaming/queries";
import { SubtitleFileControls } from "../subtitles/SubtitleManager";
import { HeroIcon } from "./HeroIcon";
import { Icon } from "./icons";
import { formatFileSize, ProgressBar, StatusBadge } from "./PosterCard";
import {
  dueLabel,
  episodeDueAt,
  episodeKeep,
  type SmartSpaceControls,
  seasonDueAt,
  seasonKeep,
} from "./SmartSpaceCard";

type Season = components["schemas"]["LibrarySeason"];
type Episode = components["schemas"]["LibraryEpisode"];
type File = components["schemas"]["LibraryMediaFile"];
type Preset = components["schemas"]["LibraryMonitoringPreset"];
type T = ReturnType<typeof useT>;

/** `Helpers.@chunk_threshold` and `@chunk_size`. */
const CHUNK = 50;

/**
 * `Helpers.episode_chunks/1`: newest first; above 50 episodes, ranges of 50
 * labelled by the numbers they hold. At or below it, one unlabelled chunk.
 */
export function episodeChunks(
  episodes: Episode[],
): { label: string | null; episodes: Episode[] }[] {
  const sorted = [...episodes].sort((a, b) => b.episode_number - a.episode_number);
  if (sorted.length <= CHUNK) {
    return [{ label: null, episodes: sorted }];
  }
  const groups = new Map<number, Episode[]>();
  for (const e of sorted) {
    const index = Math.floor((e.episode_number - 1) / CHUNK);
    groups.set(index, [...(groups.get(index) ?? []), e]);
  }
  return [...groups.entries()]
    .sort(([a], [b]) => b - a)
    .map(([, eps]) => {
      const numbers = eps.map((e) => e.episode_number);
      return { label: `${Math.min(...numbers)}-${Math.max(...numbers)}`, episodes: eps };
    });
}

/** `Formatters.format_date/1`: `Jan 20, 2008`. */
export function formatDate(iso: string | null | undefined, t: T): string {
  if (!iso) {
    return t("N/A");
  }
  const d = new Date(`${iso}T00:00:00Z`);
  if (Number.isNaN(d.getTime())) {
    return iso;
  }
  return new Intl.DateTimeFormat(getLocale().replace("_", "-"), {
    month: "short",
    day: "numeric",
    year: "numeric",
    timeZone: "UTC",
  }).format(d);
}

export const PRESETS: Preset[] = ["all", "missing", "existing", "future", "none"];

export function presetLabel(t: T, p: Preset | "custom"): string {
  switch (p) {
    case "all":
      return t("All Episodes");
    case "missing":
      return t("Missing Episodes");
    case "existing":
      return t("Existing Episodes");
    case "future":
      return t("Future Episodes");
    case "none":
      return t("No Episodes");
    case "custom":
      return t.pt("monitoring", "Custom");
  }
}

function emptyReason(t: T, p: Preset): string {
  return {
    all: t("No episodes"),
    missing: t("No missing episodes"),
    existing: t("No episodes with files"),
    future: t("No upcoming episodes"),
    none: "",
  }[p];
}

/** The viewer's date as `YYYY-MM-DD`, what the server compares air dates with. */
function today(timeZone?: string | null): string {
  if (timeZone) {
    try {
      const parts = new Intl.DateTimeFormat("en-CA", {
        timeZone,
        year: "numeric",
        month: "2-digit",
        day: "2-digit",
      }).formatToParts(new Date());
      const part = (type: string) => parts.find((p) => p.type === type)?.value;
      const year = part("year");
      const month = part("month");
      const day = part("day");
      if (year && month && day) {
        return `${year}-${month}-${day}`;
      }
    } catch {
      // An invalid stored zone falls back to the browser's date.
    }
  }
  const d = new Date();
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** The episodes each preset would monitor (`Monitoring`): season 0 is never included. */
function wanted(p: Preset, e: Episode, now: string): boolean {
  if (e.season_number === 0) {
    return false;
  }
  const future = !!e.air_date && e.air_date > now;
  switch (p) {
    case "all":
      return true;
    case "missing":
      return e.files.length === 0 || future;
    case "existing":
      return e.files.length > 0;
    case "future":
      return future;
    case "none":
      return false;
  }
}

const count = (p: Preset, eps: Episode[], now: string) =>
  eps.filter((e) => wanted(p, e, now)).length;

/** What the episode rows read back as; `custom` once none of the presets match. */
function derivedPreset(eps: Episode[], now: string): Preset | "custom" {
  if (eps.every((e) => !e.monitored)) {
    return "none";
  }
  for (const p of ["all", "missing", "existing", "future"] as const) {
    if (eps.every((e) => e.monitored === wanted(p, e, now))) {
      return p;
    }
  }
  return "custom";
}

/** The Seasons & Episodes header's one-shot preset menu. */
export function EpisodeMonitoringMenu({
  episodes,
  onApply,
  today: todayOverride,
  canEdit = true,
  smartSpace,
}: {
  episodes: Episode[];
  onApply: (p: Preset) => void;
  today?: string;
  /** Readonly users get the trigger and the disabled Smart Space line, not the presets. */
  canEdit?: boolean;
  smartSpace?: { label: string; disabled: boolean; onOpen: () => void };
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const now = todayOverride ?? today();
  return (
    <div className="relative">
      <button
        type="button"
        id="episode-monitoring-menu"
        className="btn btn-sm btn-ghost gap-1"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <Icon name="adjustments-horizontal" className="h-4 w-4" />
        <span>{presetLabel(t, derivedPreset(episodes, now))}</span>
      </button>
      {open && (
        <ul
          // biome-ignore lint/a11y/noNoninteractiveElementToInteractiveRole: mirrors Elixir markup (UI parity)
          role="menu"
          aria-label={t("Episode monitoring preset")}
          className="menu absolute right-0 z-20 mt-1 w-60 rounded-box border border-base-300 bg-base-100 p-2 shadow-lg"
        >
          {(canEdit ? PRESETS : []).map((p) => {
            const n = count(p, episodes, now);
            const disabled = p !== "none" && n === 0;
            return (
              <li key={p} className={disabled ? "menu-disabled" : undefined}>
                <button
                  type="button"
                  role="menuitem"
                  id={`episode-monitoring-menu-preset-${p}`}
                  disabled={disabled}
                  className="flex flex-col items-start gap-0"
                  onClick={() => {
                    setOpen(false);
                    onApply(p);
                  }}
                >
                  <span>
                    {presetLabel(t, p)}
                    {p !== "none" && (
                      <span className="tabular-nums text-base-content/50"> ({n})</span>
                    )}
                  </span>
                  {disabled && (
                    <span className="text-xs text-base-content/50">{emptyReason(t, p)}</span>
                  )}
                </button>
              </li>
            );
          })}
          {smartSpace && (
            <li className="mt-1 border-t border-base-300 pt-1">
              <button
                type="button"
                role="menuitem"
                id="smart-space-menu"
                disabled={smartSpace.disabled}
                onClick={() => {
                  setOpen(false);
                  smartSpace.onOpen();
                }}
              >
                <HeroIcon name="hero-sparkles" className="h-4 w-4" />
                <span>{smartSpace.label}</span>
              </button>
            </li>
          )}
        </ul>
      )}
    </div>
  );
}

function bestResolution(files: File[]): string | null {
  const h = (r: string) => Number(/(\d{3,4})p/i.exec(r)?.[1] ?? (/4k/i.test(r) ? 2160 : 0));
  let best: string | null = null;
  for (const f of files) {
    if (f.resolution && (best === null || h(f.resolution) > h(best))) {
      best = f.resolution;
    }
  }
  return best;
}

const fileName = (f: File) => (f.relative_path ?? f.path ?? "").split("/").pop() ?? "";

export function FileRow({
  file,
  canEdit,
  subtitleButtonId = `subtitle-open-${file.id}`,
  onDeleteFile,
}: {
  file: File;
  canEdit?: boolean;
  subtitleButtonId?: string;
  onDeleteFile?: (file: File) => void;
}) {
  const t = useT();
  const parts = [file.resolution, file.codec, file.audio_codec, file.hdr_format].filter(Boolean);
  return (
    <div className="flex flex-wrap items-center gap-2 py-1 text-sm" id={`file-${file.id}`}>
      <Icon name="film" className="h-4 w-4 shrink-0 text-base-content/50" />
      <span className="min-w-0 flex-1 break-all font-mono" title={file.path ?? undefined}>
        {fileName(file)}
      </span>
      {file.extra_kind && <span className="badge badge-ghost badge-sm">{file.extra_kind}</span>}
      {parts.map((p) => (
        <span key={p} className="badge badge-ghost badge-sm font-mono">
          {p}
        </span>
      ))}
      <span className="font-mono text-xs text-base-content/70">{formatFileSize(file.size)}</span>
      <SubtitleFileControls file={file} canEdit={!!canEdit} buttonId={subtitleButtonId} />
      {canEdit && onDeleteFile && (
        <button
          id={`file-delete-${file.id}`}
          type="button"
          className="btn btn-ghost btn-sm btn-square text-base-content/50 hover:text-error"
          title={t("Delete file")}
          aria-label={t("Delete file")}
          onClick={() => onDeleteFile(file)}
        >
          <Icon name="trash" className="h-4 w-4" />
        </button>
      )}
    </div>
  );
}

function EpisodeRow({
  episode,
  canEdit,
  autoSearching = false,
  onToggle,
  onDeleteFile,
  onManualSearch,
  onAutoSearch,
  smartSpace,
}: {
  episode: Episode;
  canEdit: boolean;
  autoSearching?: boolean;
  onToggle: (e: Episode) => void;
  onDeleteFile?: (file: File) => void;
  onManualSearch?: () => void;
  onAutoSearch?: () => void;
  smartSpace?: SmartSpaceControls;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const quality = bestResolution(episode.files);
  const still = stillUrl(episode.still_path);
  const monitorLabel = episode.monitored
    ? t.pt("monitoring", "Unmonitor")
    : t.pt("monitoring", "Monitor");
  const playable = episode.files.find((f) => !f.extra_kind);
  const dueAt = smartSpace ? episodeDueAt(smartSpace.data, episode.id) : null;
  const kept = smartSpace ? episodeKeep(smartSpace.data, episode.id) !== undefined : false;
  const keepLabel = kept ? t("Stop keeping") : t("Keep");
  // Shares its cache entry with the detail page's next-episode lookup.
  const progress = useQuery({ ...progressQuery("episode", episode.id), enabled: !!playable }).data;
  return (
    <li
      id={`episode-${episode.id}-row`}
      className={`relative px-3 py-2 ${episode.files.length > 0 ? "border-l-2 border-l-success" : ""}`}
    >
      <ProgressBar progress={progress && { ...progress, watched: !!progress.watched }} />
      <div className="flex items-center gap-3">
        <button
          type="button"
          className="flex min-w-0 flex-1 items-center gap-2 text-left hover:text-primary"
          aria-expanded={open}
          aria-controls={`episode-${episode.id}-detail`}
          onClick={() => setOpen(!open)}
        >
          <Icon
            name={open ? "chevron-down" : "chevron-right"}
            className="h-3 w-3 text-base-content/40"
          />
          <span className="w-8 text-right font-mono text-sm tabular-nums text-base-content/70">
            {episode.episode_number}
          </span>
          <span className="truncate text-sm font-medium">{episode.title || t("TBA")}</span>
        </button>
        {quality && <span className="badge badge-ghost badge-sm font-mono">{quality}</span>}
        <span className="hidden text-xs tabular-nums text-base-content/50 sm:block">
          {episode.air_date ? formatDate(episode.air_date, t) : ""}
        </span>
        <StatusBadge status={{ state: episode.status, monitored: episode.monitored }} />
        {playable ? (
          <Link
            id={`episode-${episode.id}-play`}
            to="/play/$type/$id"
            params={{ type: "episode", id: episode.id }}
            className="btn btn-ghost btn-sm btn-square"
            title={t("Play")}
            aria-label={t("Play")}
          >
            <Icon name="play" solid className="h-4 w-4" />
          </Link>
        ) : (
          <button
            id={`episode-${episode.id}-play`}
            type="button"
            className="btn btn-ghost btn-sm btn-square"
            disabled
            title={t("No file yet")}
            aria-label={t("Play, no file yet")}
          >
            <Icon name="play" solid className="h-4 w-4" />
          </button>
        )}
        {canEdit && (
          <button
            type="button"
            className="btn btn-ghost btn-sm btn-square"
            title={monitorLabel}
            aria-label={monitorLabel}
            onClick={() => onToggle(episode)}
          >
            <Icon name="bookmark" solid={episode.monitored} className="h-4 w-4" />
          </button>
        )}
        {onAutoSearch && (
          <button
            type="button"
            id={`episode-${episode.id}-auto-search`}
            className="btn btn-ghost btn-sm btn-square"
            disabled={autoSearching}
            title={t("Auto search")}
            aria-label={t("Auto search")}
            onClick={onAutoSearch}
          >
            {autoSearching ? (
              <span className="loading loading-spinner loading-sm" />
            ) : (
              <HeroIcon name="hero-bolt" className="size-4 text-primary" />
            )}
          </button>
        )}
        {onManualSearch && (
          <button
            type="button"
            id={`episode-${episode.id}-manual-search`}
            className="btn btn-ghost btn-sm btn-square"
            title={t("Manual search")}
            aria-label={t("Manual search")}
            onClick={onManualSearch}
          >
            <Icon name="magnifying-glass" className="h-4 w-4" />
          </button>
        )}
        {smartSpace && smartSpace.data.rule?.unit === "episode" && smartSpace.canKeep && (
          <button
            type="button"
            id={`episode-${episode.id}-keep`}
            className="btn btn-ghost btn-sm btn-square"
            aria-pressed={kept}
            aria-label={keepLabel}
            title={dueAt ? dueLabel(t, dueAt) : keepLabel}
            disabled={smartSpace.busy}
            onClick={() => smartSpace.onKeepEpisode(episode.id)}
          >
            <HeroIcon
              name={kept ? "hero-lock-closed-solid" : "hero-lock-open"}
              className={kept ? "w-4 h-4" : "w-4 h-4 text-base-content/40"}
            />
          </button>
        )}
      </div>
      {open && (
        <div id={`episode-${episode.id}-detail`} className="mt-2 space-y-2 pl-14 text-sm">
          {still && <img src={still} alt="" className="max-h-32 rounded" loading="lazy" />}
          {episode.overview && <p className="text-base-content/70">{episode.overview}</p>}
          {episode.files.map((f) => (
            <FileRow key={f.id} file={f} canEdit={canEdit} onDeleteFile={onDeleteFile} />
          ))}
          {playable && <CopyStreamLink fileId={playable.id} />}
        </div>
      )}
    </li>
  );
}

function EpisodeList({
  episodes,
  canEdit,
  autoSearchingEpisode,
  onToggle,
  onDeleteFile,
  onManualSearchEpisode,
  onAutoSearchEpisode,
  smartSpace,
}: {
  episodes: Episode[];
  canEdit: boolean;
  autoSearchingEpisode?: string | null;
  onToggle: (e: Episode) => void;
  onDeleteFile?: (file: File) => void;
  onManualSearchEpisode?: (e: Episode) => void;
  onAutoSearchEpisode?: (e: Episode) => void;
  smartSpace?: SmartSpaceControls;
}) {
  return (
    <ul className="divide-y divide-base-200 rounded-lg bg-base-100">
      {episodes.map((e) => (
        <EpisodeRow
          key={e.id}
          episode={e}
          canEdit={canEdit}
          autoSearching={autoSearchingEpisode === e.id}
          onToggle={onToggle}
          onDeleteFile={onDeleteFile}
          onManualSearch={onManualSearchEpisode ? () => onManualSearchEpisode(e) : undefined}
          onAutoSearch={onAutoSearchEpisode ? () => onAutoSearchEpisode(e) : undefined}
          smartSpace={smartSpace}
        />
      ))}
    </ul>
  );
}

function Chunks({
  season,
  list,
  canEdit,
  autoSearchingEpisode,
  onToggle,
  onDeleteFile,
  onManualSearchEpisode,
  onAutoSearchEpisode,
  smartSpace,
}: {
  season: number;
  list: Episode[];
  canEdit: boolean;
  autoSearchingEpisode?: string | null;
  onToggle: (e: Episode) => void;
  onDeleteFile?: (file: File) => void;
  onManualSearchEpisode?: (e: Episode) => void;
  onAutoSearchEpisode?: (e: Episode) => void;
  smartSpace?: SmartSpaceControls;
}) {
  const t = useT();
  const chunks = episodeChunks(list);
  // Keys toggled away from their default: the newest chunk starts open, the rest closed.
  const [toggled, setToggled] = useState<Set<string>>(new Set());
  const only = chunks.length === 1 ? chunks[0] : undefined;
  if (only && only.label === null) {
    return (
      <EpisodeList
        episodes={only.episodes}
        canEdit={canEdit}
        autoSearchingEpisode={autoSearchingEpisode}
        onToggle={onToggle}
        onDeleteFile={onDeleteFile}
        onManualSearchEpisode={onManualSearchEpisode}
        onAutoSearchEpisode={onAutoSearchEpisode}
        smartSpace={smartSpace}
      />
    );
  }
  return (
    <>
      {chunks.map((c, index) => {
        const key = c.label ?? "";
        const open = index === 0 ? !toggled.has(key) : toggled.has(key);
        return (
          <div key={key}>
            <button
              type="button"
              id={`season-${season}-chunk-${key}-toggle`}
              className="btn btn-ghost btn-block justify-start gap-2 px-3 font-normal"
              aria-expanded={open}
              onClick={() => {
                const next = new Set(toggled);
                if (next.has(key)) {
                  next.delete(key);
                } else {
                  next.add(key);
                }
                setToggled(next);
              }}
            >
              <Icon
                name={open ? "chevron-down" : "chevron-right"}
                className="h-4 w-4 text-base-content/40"
              />
              <span className="text-sm font-medium">
                {t("Episodes %{range}", { range: c.label ?? "" })}
              </span>
              <span className="text-xs text-base-content/60">{c.episodes.length}</span>
            </button>
            {open && (
              <EpisodeList
                episodes={c.episodes}
                canEdit={canEdit}
                autoSearchingEpisode={autoSearchingEpisode}
                onToggle={onToggle}
                onDeleteFile={onDeleteFile}
                onManualSearchEpisode={onManualSearchEpisode}
                onAutoSearchEpisode={onAutoSearchEpisode}
                smartSpace={smartSpace}
              />
            )}
          </div>
        );
      })}
    </>
  );
}

type SeasonState = "all" | "partial" | "none";

function seasonState(eps: Episode[]): SeasonState {
  const n = eps.filter((e) => e.monitored).length;
  return n === 0 ? "none" : n === eps.length ? "all" : "partial";
}

function SeasonSection({
  season,
  expanded,
  onExpand,
  canEdit,
  autoSearchingSeason = false,
  autoSearchingEpisode,
  onToggleEpisode,
  onToggleSeason,
  onFetchSubtitles,
  fetchingSubtitles,
  onDeleteSeasonFiles,
  onDeleteFile,
  onAutoSearchSeason,
  onAutoSearchEpisode,
  onManualSearchSeason,
  onManualSearchEpisode,
  smartSpace,
}: {
  season: Season;
  expanded: boolean;
  onExpand: () => void;
  canEdit: boolean;
  autoSearchingSeason?: boolean;
  autoSearchingEpisode?: string | null;
  onToggleEpisode: (e: Episode) => void;
  onToggleSeason: (season: number, monitored: boolean) => void;
  onFetchSubtitles?: (season: number) => void;
  fetchingSubtitles?: boolean;
  onDeleteSeasonFiles?: (seasonNumber: number) => void;
  onDeleteFile?: (file: File) => void;
  onAutoSearchSeason?: (seasonNumber: number) => void;
  onAutoSearchEpisode?: (episode: Episode) => void;
  onManualSearchSeason?: (seasonNumber: number) => void;
  onManualSearchEpisode?: (episode: Episode) => void;
  smartSpace?: SmartSpaceControls;
}) {
  const t = useT();
  const eps = season.episodes;
  const dueAt = smartSpace ? seasonDueAt(smartSpace.data, season.season_number) : null;
  const kept = smartSpace ? seasonKeep(smartSpace.data, season.season_number) !== undefined : false;
  const keepLabel = kept ? t("Stop keeping") : t("Keep");
  const missing = eps.filter((e) => e.status === "missing").length;
  const upcoming = eps.filter((e) => e.status === "upcoming").length;
  const downloading = eps.filter((e) => e.status === "downloading").length;
  const hasFiles = eps.some((e) => e.files.length > 0);
  const state = seasonState(eps);
  const tooltip = {
    all: t("Unmonitor season"),
    partial: t("Monitor all episodes"),
    none: t("Monitor season"),
  }[state];
  const chip =
    missing > 0
      ? { cls: "badge-warning", text: t.nt("%{count} missing", "%{count} missing", missing) }
      : upcoming > 0
        ? { cls: "badge-ghost", text: t.nt("%{count} upcoming", "%{count} upcoming", upcoming) }
        : season.total > 0 && season.available === season.total
          ? { cls: "badge-success", text: t("complete") }
          : null;
  return (
    <div id={`season-${season.season_number}`} className="p-4">
      <div className="mb-2 flex flex-wrap items-center gap-2">
        <button
          type="button"
          className="flex flex-1 flex-wrap items-center gap-2 text-left"
          aria-expanded={expanded}
          aria-controls={`season-${season.season_number}-episodes`}
          onClick={onExpand}
        >
          <Icon
            name={expanded ? "chevron-down" : "chevron-right"}
            className="h-4 w-4 text-base-content/40"
          />
          <span className="badge badge-primary badge-lg shrink-0 font-bold">
            {t.pt("tv", "S%{number}", { number: season.season_number })}
          </span>
          <span className="shrink-0 text-sm text-base-content/70">
            {season.available}/{season.total}
          </span>
          <progress
            className="progress progress-success w-16 shrink-0"
            value={season.available}
            max={season.total}
          />
          {downloading > 0 && (
            <span className="badge badge-info badge-soft">
              {t.nt("%{count} downloading", "%{count} downloading", downloading)}
            </span>
          )}
          {chip && <span className={`badge badge-sm ${chip.cls}`}>{chip.text}</span>}
          {season.size > 0 && (
            <span className="shrink-0 font-mono text-sm text-base-content/70">
              {formatFileSize(season.size)}
            </span>
          )}
        </button>
        {smartSpace && dueAt && (
          <span
            id={`season-${season.season_number}-smart-space-due`}
            className="badge badge-warning badge-soft gap-1"
          >
            <HeroIcon name="hero-sparkles" className="size-3.5" />
            {dueLabel(t, dueAt)}
          </span>
        )}
        {smartSpace && smartSpace.data.rule?.unit === "season" && smartSpace.canKeep && (
          <button
            type="button"
            id={`season-${season.season_number}-keep`}
            className="btn btn-xs btn-ghost gap-1"
            aria-pressed={kept}
            aria-label={keepLabel}
            title={keepLabel}
            disabled={smartSpace.busy}
            onClick={() => smartSpace.onKeepSeason(season.season_number)}
          >
            <HeroIcon
              name={kept ? "hero-lock-closed-solid" : "hero-lock-open"}
              className={kept ? "w-4 h-4" : "w-4 h-4 text-base-content/40"}
            />
            <span className="text-xs">{t("Keep")}</span>
          </button>
        )}
        {canEdit && (
          <button
            type="button"
            className="btn btn-ghost btn-sm btn-square"
            title={tooltip}
            aria-label={tooltip}
            onClick={() => onToggleSeason(season.season_number, state !== "all")}
          >
            <Icon name="bookmark" solid={state === "all"} className="h-4 w-4" />
          </button>
        )}
        {onAutoSearchSeason && (
          <button
            type="button"
            id={`season-${season.season_number}-auto-search`}
            className="btn btn-ghost btn-sm gap-1"
            disabled={autoSearchingSeason}
            aria-label={t("Auto search season")}
            title={t("Auto search season")}
            onClick={() => onAutoSearchSeason(season.season_number)}
          >
            {autoSearchingSeason ? (
              <span className="loading loading-spinner loading-sm" />
            ) : (
              <HeroIcon name="hero-bolt" className="size-4 text-primary" />
            )}
            {t("Auto")}
          </button>
        )}
        {onManualSearchSeason && (
          <button
            type="button"
            id={`season-${season.season_number}-manual-search`}
            className="btn btn-ghost btn-sm btn-square"
            aria-label={t("Manual search")}
            title={t("Manual search")}
            onClick={() => onManualSearchSeason(season.season_number)}
          >
            <Icon name="magnifying-glass" className="h-4 w-4" />
          </button>
        )}
        {onFetchSubtitles && (
          <button
            type="button"
            id={`season-${season.season_number}-subtitles`}
            className="btn btn-ghost btn-sm btn-square"
            aria-label={t("Get subtitles for this season")}
            title={t("Get subtitles for this season")}
            disabled={fetchingSubtitles}
            onClick={() => onFetchSubtitles(season.season_number)}
          >
            {fetchingSubtitles ? (
              <span className="loading loading-spinner loading-sm" />
            ) : (
              <HeroIcon name="hero-language" className="size-4" />
            )}
          </button>
        )}
        {canEdit && hasFiles && onDeleteSeasonFiles && (
          <button
            type="button"
            id={`season-${season.season_number}-delete-files`}
            className="btn btn-ghost btn-sm btn-square text-error"
            aria-label={t("Delete season files")}
            title={t("Delete season files")}
            onClick={() => onDeleteSeasonFiles(season.season_number)}
          >
            <Icon name="trash" className="h-4 w-4" />
          </button>
        )}
      </div>
      {expanded && (
        <div id={`season-${season.season_number}-episodes`}>
          <Chunks
            season={season.season_number}
            list={eps}
            canEdit={canEdit}
            autoSearchingEpisode={autoSearchingEpisode}
            onToggle={onToggleEpisode}
            onDeleteFile={onDeleteFile}
            onManualSearchEpisode={onManualSearchEpisode}
            onAutoSearchEpisode={onAutoSearchEpisode}
            smartSpace={smartSpace}
          />
        </div>
      )}
    </div>
  );
}

/** Seasons as collapsible groups. The highest season number starts open. */
export function SeasonList({
  seasons,
  defaultSeason,
  canEdit,
  autoSearchingSeason,
  autoSearchingEpisode,
  onToggleEpisode,
  onToggleSeason,
  onFetchSubtitles,
  fetchingSeason,
  onDeleteSeasonFiles,
  onDeleteFile,
  onAutoSearchSeason,
  onAutoSearchEpisode,
  onManualSearchSeason,
  onManualSearchEpisode,
  smartSpace,
}: {
  seasons: Season[];
  /** The season of the episode to play next; the newest season when unknown (`default_expanded_seasons/2`). */
  defaultSeason?: number | null;
  canEdit: boolean;
  autoSearchingSeason?: number | null;
  autoSearchingEpisode?: string | null;
  onToggleEpisode: (e: Episode) => void;
  onToggleSeason: (season: number, monitored: boolean) => void;
  onFetchSubtitles?: (season: number) => void;
  fetchingSeason?: number | null;
  onDeleteSeasonFiles?: (seasonNumber: number) => void;
  onDeleteFile?: (file: File) => void;
  onAutoSearchSeason?: (seasonNumber: number) => void;
  onAutoSearchEpisode?: (episode: Episode) => void;
  onManualSearchSeason?: (seasonNumber: number) => void;
  onManualSearchEpisode?: (episode: Episode) => void;
  smartSpace?: SmartSpaceControls;
}) {
  const [toggled, setToggled] = useState<Set<number> | null>(null);
  const ordered = [...seasons].sort((a, b) => b.season_number - a.season_number);
  const preferred = ordered.find((s) => s.season_number === defaultSeason) ?? ordered[0];
  const initial = new Set(preferred ? [preferred.season_number] : []);
  const open = toggled ?? initial;
  return (
    <div className="divide-y divide-base-300">
      {ordered.map((s) => (
        <SeasonSection
          key={s.season_number}
          season={s}
          expanded={open.has(s.season_number)}
          onExpand={() => {
            const next = new Set(open);
            if (next.has(s.season_number)) {
              next.delete(s.season_number);
            } else {
              next.add(s.season_number);
            }
            setToggled(next);
          }}
          canEdit={canEdit}
          autoSearchingSeason={autoSearchingSeason === s.season_number}
          autoSearchingEpisode={autoSearchingEpisode}
          onToggleEpisode={onToggleEpisode}
          onToggleSeason={onToggleSeason}
          onFetchSubtitles={onFetchSubtitles}
          fetchingSubtitles={fetchingSeason === s.season_number}
          onDeleteSeasonFiles={onDeleteSeasonFiles}
          onDeleteFile={onDeleteFile}
          onAutoSearchSeason={onAutoSearchSeason}
          onAutoSearchEpisode={onAutoSearchEpisode}
          onManualSearchSeason={onManualSearchSeason}
          onManualSearchEpisode={onManualSearchEpisode}
          smartSpace={smartSpace}
        />
      ))}
    </div>
  );
}
