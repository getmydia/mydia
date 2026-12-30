import { type ReactNode, useState } from "react";
import type { components } from "../../api/schema";
import { useShellFlags } from "../../app/navData";
import { getLocale, useT } from "../../i18n";
import { SubtitleTrackBadges } from "../subtitles/SubtitleManager";
import { EpisodeDownloadRing, EpisodeDownloads } from "./detail/DownloadBanner";
import { useItemData } from "./detail/itemData";
import { AudioTracks, FileActions } from "./detail/MediaFiles";
import {
  bestFile,
  episodeDetail,
  episodeTooltip,
  fileName,
  playerUrl,
  shortenCodec,
} from "./detail/model";
import { TranscodeBadges } from "./detail/Transcodes";
import { HeroIcon } from "./HeroIcon";
import { Icon } from "./icons";
import { formatFileSize, StatusBadge } from "./PosterCard";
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
export type Preset = components["schemas"]["LibraryMonitoringPreset"];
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

export const PRESETS: Preset[] = ["all", "missing", "existing", "future", "first_episode", "none"];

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
    case "first_episode":
      return t("First Episode");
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
    first_episode: t("No episodes"),
    // Always offered: they are about what is not monitored too.
    future: "",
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

/** Whether `a` comes after `b` in the show. */
const isAfter = (a: Episode, b: Episode) =>
  a.season_number > b.season_number ||
  (a.season_number === b.season_number && a.episode_number > b.episode_number);

/**
 * The episodes each preset would monitor (`Monitoring`): season 0 is never
 * included. An undated episode is a future one only after everything that
 * aired, as in the server's `Aired::is_future`.
 */
function wantedEpisodes(p: Preset, all: Episode[], now: string): Set<string> {
  const eps = all.filter((e) => e.season_number > 0);
  const aired = eps.filter((e) => !!e.air_date && e.air_date <= now);
  const last = aired.reduce<Episode | null>((a, e) => (a && !isAfter(e, a) ? a : e), null);
  const first = eps.reduce<Episode | null>((a, e) => (a && !isAfter(a, e) ? a : e), null);
  const isFuture = (e: Episode) => (e.air_date ? e.air_date > now : !last || isAfter(e, last));
  return new Set(eps.filter((e) => wanted(p, e, isFuture(e), first)).map((e) => e.id));
}

function wanted(p: Preset, e: Episode, future: boolean, first: Episode | null): boolean {
  switch (p) {
    case "all":
      return true;
    case "missing":
      return e.files.length === 0 || future;
    case "existing":
      return e.files.length > 0;
    case "future":
      return future;
    case "first_episode":
      return e.id === first?.id;
    case "none":
      return false;
  }
}

/**
 * What the episode rows read back as; `custom` once none of the presets match.
 * `future` and `first_episode` are also stored on the show, which tells them
 * apart from rows that happen to look the same.
 */
function derivedPreset(
  eps: Episode[],
  now: string,
  newSeasons: string | null | undefined,
): Preset | "custom" {
  const matches = (p: Preset) => {
    const on = wantedEpisodes(p, eps, now);
    return eps.every((e) => e.monitored === on.has(e.id));
  };
  if ((newSeasons === "future" || newSeasons === "first_episode") && matches(newSeasons)) {
    return newSeasons;
  }
  if (eps.every((e) => !e.monitored)) {
    return "none";
  }
  for (const p of ["all", "missing", "existing", "future", "first_episode"] as const) {
    if (matches(p)) {
      return p;
    }
  }
  return "custom";
}

/** The Seasons & Episodes header's one-shot preset menu. */
export function EpisodeMonitoringMenu({
  episodes,
  newSeasons,
  onApply,
  today: todayOverride,
  canEdit = true,
  smartSpace,
}: {
  episodes: Episode[];
  /** The show's `monitor_new_seasons`. */
  newSeasons?: string | null;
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
        <span>
          {t("Monitoring: %{preset}", {
            preset: presetLabel(t, derivedPreset(episodes, now, newSeasons)),
          })}
        </span>
        <HeroIcon name="chevron-down" className="h-3 w-3 opacity-60" />
      </button>
      {open && (
        <ul
          // biome-ignore lint/a11y/noNoninteractiveElementToInteractiveRole: mirrors Elixir markup (UI parity)
          role="menu"
          aria-label={t("Episode monitoring preset")}
          className="menu absolute right-0 z-20 mt-1 w-60 rounded-box border border-base-300 bg-base-100 p-2 shadow-lg"
        >
          {(canEdit ? PRESETS : []).map((p) => {
            const n = wantedEpisodes(p, episodes, now).size;
            const disabled = p !== "none" && p !== "future" && n === 0;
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
                  {p === "future" && (
                    <span className="text-xs text-base-content/50">
                      {t("Includes episodes announced later")}
                    </span>
                  )}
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

/** One file of an expanded episode (`Components.episode_file_row/1`). */
function EpisodeFile({
  file,
  episode,
  playerEnabled,
  canEdit,
  onDeleteFile,
}: {
  file: File;
  episode: Episode;
  playerEnabled: boolean;
  canEdit: boolean;
  onDeleteFile?: (file: File) => void;
}) {
  const t = useT();
  return (
    <>
      <div
        id={`episode-file-row-${file.id}`}
        className="flex flex-col gap-3 py-1 @md/eprow:flex-row @md/eprow:items-start @md/eprow:justify-between @md/eprow:gap-4"
      >
        <div className="flex min-w-0 flex-col gap-1 @md/eprow:flex-1">
          <div className="flex min-w-0 items-center gap-2">
            <HeroIcon name="document" className="h-4 w-4 flex-shrink-0 text-base-content/50" />
            <span
              className="line-clamp-2 min-w-0 font-mono text-sm wrap-anywhere"
              title={file.path ?? undefined}
            >
              {fileName(t, file)}
            </span>
          </div>
          <div className="flex flex-wrap items-center gap-1.5 pl-0 text-xs @md/eprow:pl-6">
            <span className="badge badge-primary badge-xs">{file.resolution ?? "?"}</span>
            {file.codec && (
              <span className="text-base-content/60" title={file.codec}>
                {shortenCodec(file.codec)}
              </span>
            )}
            <AudioTracks file={file} className="text-base-content/60" />
            <span className="text-base-content/60">{formatFileSize(file.size)}</span>
          </div>
          <SubtitleTrackBadges fileId={file.id} />
        </div>
        <FileActions
          file={file}
          container="eprow"
          subtitleButtonId={`subtitle-open-${file.id}`}
          playUrl={
            playerEnabled ? playerUrl("episode", episode.id, file.id, episode.title) : undefined
          }
          canEdit={canEdit}
          itemKind="episode"
          onDeleteFile={onDeleteFile}
        />
      </div>
      <TranscodeBadges file={file} className="mt-1 @md/eprow:pl-6" />
    </>
  );
}

const TOOL = "join-item btn btn-sm btn-square btn-ghost";
const JOIN =
  "join rounded-lg border border-base-300 [&>*:not(:first-child)]:border-l [&>*:not(:first-child)]:border-base-300";

/**
 * `SeasonComponents.episode_rows/1`'s row: two stacked lines, which become one
 * grid with fixed columns once the row (not the window) is wide enough.
 */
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
  const { player_enabled } = useShellFlags();
  const { downloads, summary, findFile } = useItemData();
  const [open, setOpen] = useState(false);
  const best = bestFile(episode.files);
  const download = best ? undefined : summary?.byEpisode.get(episode.id);
  const quality = best?.resolution;
  const monitorLabel = episode.monitored ? t("Stop monitoring") : t("Start monitoring");
  const dueAt = smartSpace ? episodeDueAt(smartSpace.data, episode.id) : null;
  const kept = smartSpace ? episodeKeep(smartSpace.data, episode.id) !== undefined : false;
  const keepLabel = kept ? t("Stop keeping") : t("Keep");
  const id = `episode-${episode.id}`;
  const disclosure = {
    type: "button" as const,
    "aria-expanded": open,
    "aria-controls": `${id}-detail`,
    onClick: () => setOpen(!open),
  };
  return (
    <li
      id={`${id}-row`}
      className={`@container/eprow px-3 py-2 ${best ? "border-l-2 border-l-success" : ""}`}
    >
      <div className="flex flex-col gap-1 @md/eprow:grid @md/eprow:grid-cols-[2.75rem_minmax(0,1fr)_3.5rem_5.5rem_1.5rem_auto] @md/eprow:items-center @md/eprow:gap-x-3 @md/eprow:gap-y-0">
        <div className="flex min-w-0 flex-1 items-center gap-1 @md/eprow:contents">
          <button
            {...disclosure}
            className="flex flex-shrink-0 cursor-pointer items-center gap-1 hover:text-primary @md/eprow:w-full @max-md/eprow:min-h-6"
          >
            <HeroIcon
              name={open ? "chevron-down" : "chevron-right"}
              className="h-3 w-3 text-base-content/40"
            />
            <span className="font-mono text-sm font-medium text-base-content/70 tabular-nums @md/eprow:ml-auto">
              {episode.episode_number}
            </span>
          </button>
          <button
            {...disclosure}
            className="min-w-0 flex-1 cursor-pointer text-left @max-md/eprow:min-h-6"
          >
            <span className="block truncate text-sm font-medium hover:text-primary">
              {episode.title || t("TBA")}
            </span>
          </button>
        </div>
        <div className="flex items-center justify-between gap-2 @md/eprow:contents">
          <div className="flex items-center gap-2 @md/eprow:contents">
            <div className="flex items-center @md/eprow:justify-end">
              {quality && (
                <span className="badge badge-ghost badge-sm font-mono tabular-nums">{quality}</span>
              )}
            </div>
            <div className="text-xs text-base-content/50 tabular-nums @md/eprow:text-right">
              {episode.air_date ? formatDate(episode.air_date, t) : ""}
            </div>
          </div>
          <div className="flex items-center gap-2 @md/eprow:contents">
            {download ? (
              <EpisodeDownloadRing episodeId={episode.id} download={download} />
            ) : (
              <StatusBadge
                status={{ state: episode.status, monitored: episode.monitored }}
                tip={episodeTooltip(t, episode)}
                className="tooltip-left before:whitespace-pre-line @md/eprow:justify-self-end"
              />
            )}
            <div className="flex-shrink-0 @md/eprow:justify-self-end @md/eprow:border-l @md/eprow:border-base-300 @md/eprow:pl-3">
              <div id={`${id}-actions`} className={JOIN}>
                {player_enabled &&
                  (best ? (
                    <a
                      id={`${id}-play`}
                      href={playerUrl("episode", episode.id, best.id, episode.title)}
                      className={TOOL}
                      title={t("Play")}
                      aria-label={t("Play")}
                    >
                      <HeroIcon name="play-solid" className="h-4 w-4" />
                    </a>
                  ) : (
                    <button
                      id={`${id}-play`}
                      type="button"
                      className={TOOL}
                      disabled
                      title={t("No file yet")}
                      aria-label={t("Play, no file yet")}
                    >
                      <HeroIcon name="play-solid" className="h-4 w-4" />
                    </button>
                  ))}
                {onAutoSearch && (
                  <button
                    type="button"
                    id={`${id}-auto-search`}
                    className={TOOL}
                    disabled={autoSearching}
                    title={t("Auto search")}
                    aria-label={t("Auto search")}
                    onClick={onAutoSearch}
                  >
                    {autoSearching ? (
                      <span className="loading loading-spinner loading-sm" />
                    ) : (
                      <HeroIcon name="bolt" className="h-4 w-4 text-primary" />
                    )}
                  </button>
                )}
                {onManualSearch && (
                  <button
                    type="button"
                    id={`${id}-manual-search`}
                    className={TOOL}
                    title={t("Manual search")}
                    aria-label={t("Manual search")}
                    onClick={onManualSearch}
                  >
                    <HeroIcon name="magnifying-glass" className="h-4 w-4" />
                  </button>
                )}
                {smartSpace && smartSpace.data.rule?.unit === "episode" && smartSpace.canKeep && (
                  <button
                    type="button"
                    id={`${id}-keep`}
                    className={TOOL}
                    aria-pressed={kept}
                    aria-label={keepLabel}
                    title={dueAt ? dueLabel(t, dueAt) : keepLabel}
                    disabled={smartSpace.busy}
                    onClick={() => smartSpace.onKeepEpisode(episode.id)}
                  >
                    <HeroIcon
                      name={kept ? "lock-closed-solid" : "lock-open"}
                      className={kept ? "h-4 w-4" : "h-4 w-4 text-base-content/40"}
                    />
                  </button>
                )}
                {canEdit && (
                  <button
                    type="button"
                    id={`${id}-monitor`}
                    className={TOOL}
                    title={monitorLabel}
                    aria-label={monitorLabel}
                    onClick={() => onToggle(episode)}
                  >
                    <HeroIcon
                      name={episode.monitored ? "bookmark-solid" : "bookmark"}
                      className={episode.monitored ? "h-4 w-4" : "h-4 w-4 text-base-content/40"}
                    />
                  </button>
                )}
              </div>
            </div>
          </div>
        </div>
      </div>
      {open && (
        <div id={`${id}-detail`} className="mt-2 ml-2 space-y-1 @md/eprow:ml-8">
          {episode.files.map((f) => (
            <div key={f.id} className="rounded bg-base-200/50 p-2">
              <EpisodeFile
                file={f}
                episode={episode}
                playerEnabled={player_enabled}
                canEdit={canEdit}
                onDeleteFile={onDeleteFile}
              />
            </div>
          ))}
          {!best && (
            <div id={`${id}-no-file`} className="space-y-2 rounded bg-base-200/50 p-3">
              <div className="flex items-center gap-2">
                <HeroIcon
                  name="information-circle"
                  className="h-4 w-4 shrink-0 text-base-content/50"
                />
                <span className="text-sm">{episodeDetail(t, episode)}</span>
              </div>
              <EpisodeDownloads downloads={downloads.filter((d) => d.episode_id === episode.id)} />
              {findFile && (
                <button
                  type="button"
                  id={`find-file-${id}`}
                  className="btn btn-outline btn-xs"
                  onClick={() => findFile(episode)}
                >
                  <HeroIcon name="document-magnifying-glass" className="h-3.5 w-3.5" />{" "}
                  {t("Find file on disk")}
                </button>
              )}
            </div>
          )}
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

/** `SeasonComponents.monitoring_icon/1`: a half-filled bookmark for a partly monitored season. */
function MonitoringIcon({ state }: { state: SeasonState }) {
  if (state !== "partial") {
    return <HeroIcon name={state === "all" ? "bookmark-solid" : "bookmark"} className="h-4 w-4" />;
  }
  return (
    <span className="relative inline-flex">
      <HeroIcon name="bookmark" className="h-4 w-4" />
      <span className="absolute inset-0 overflow-hidden" style={{ clipPath: "inset(50% 0 0 0)" }}>
        <HeroIcon name="bookmark-solid" className="h-4 w-4" />
      </span>
    </span>
  );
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
  onRescanSeason,
  rescanning = false,
  segments,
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
  onRescanSeason?: (seasonNumber: number) => void;
  rescanning?: boolean;
  /** The season's skip-segment row. */
  segments?: ReactNode;
  smartSpace?: SmartSpaceControls;
}) {
  const t = useT();
  const eps = season.episodes;
  const dueAt = smartSpace ? seasonDueAt(smartSpace.data, season.season_number) : null;
  const kept = smartSpace ? seasonKeep(smartSpace.data, season.season_number) !== undefined : false;
  const keepLabel = kept ? t("Stop keeping") : t("Keep");
  const { summary } = useItemData();
  const inDownload = eps.filter((e) => e.files.length === 0 && summary?.byEpisode.has(e.id));
  // An episode a season pack is fetching reads "missing": its status knows its own downloads only.
  const missing = eps.filter((e) => e.status === "missing" && !inDownload.includes(e)).length;
  const upcoming = eps.filter((e) => e.status === "upcoming").length;
  const downloading = inDownload.length;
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
      <div className="mb-3 flex flex-wrap items-center gap-2">
        <button
          type="button"
          id={`season-${season.season_number}-toggle`}
          className="flex cursor-pointer flex-wrap items-center gap-2 text-left"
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
            <span className="badge badge-info badge-soft gap-1">
              <HeroIcon name="arrow-down-tray" className="size-3.5" />
              {t.nt("%{count} downloading", "%{count} downloading", downloading)}
            </span>
          )}
          {chip && <span className={`badge ${chip.cls}`}>{chip.text}</span>}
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
        <div className={JOIN}>
          {onAutoSearchSeason && (
            <button
              type="button"
              id={`season-${season.season_number}-auto-search`}
              className="join-item btn btn-sm btn-ghost gap-1"
              disabled={autoSearchingSeason}
              aria-label={t("Auto search season")}
              title={t("Auto search season")}
              onClick={() => onAutoSearchSeason(season.season_number)}
            >
              {autoSearchingSeason ? (
                <span className="loading loading-spinner loading-sm" />
              ) : (
                <HeroIcon name="bolt" className="h-4 w-4 text-primary" />
              )}
              {t("Auto")}
            </button>
          )}
          {onManualSearchSeason && (
            <button
              type="button"
              id={`season-${season.season_number}-manual-search`}
              className={TOOL}
              aria-label={t("Manual search")}
              title={t("Manual search")}
              onClick={() => onManualSearchSeason(season.season_number)}
            >
              <HeroIcon name="magnifying-glass" className="h-4 w-4" />
            </button>
          )}
          {onRescanSeason && (
            <button
              type="button"
              id={`season-${season.season_number}-rescan`}
              className={TOOL}
              aria-label={t("Re-scan")}
              title={t("Re-scan")}
              disabled={rescanning}
              onClick={() => onRescanSeason(season.season_number)}
            >
              {rescanning ? (
                <span className="loading loading-spinner loading-sm" />
              ) : (
                <HeroIcon name="arrow-path" className="h-4 w-4" />
              )}
            </button>
          )}
          {canEdit && (
            <button
              type="button"
              id={`season-${season.season_number}-monitor-toggle`}
              className={`${TOOL} ${state === "none" ? "text-base-content/40" : ""}`}
              title={tooltip}
              aria-label={tooltip}
              onClick={() => onToggleSeason(season.season_number, state !== "all")}
            >
              <MonitoringIcon state={state} />
            </button>
          )}
          {onFetchSubtitles && (
            <button
              type="button"
              id={`season-${season.season_number}-subtitles`}
              className={TOOL}
              aria-label={t("Get subtitles for this season")}
              title={t("Get subtitles for this season")}
              disabled={fetchingSubtitles}
              onClick={() => onFetchSubtitles(season.season_number)}
            >
              {fetchingSubtitles ? (
                <span className="loading loading-spinner loading-sm" />
              ) : (
                <HeroIcon name="language" className="h-4 w-4" />
              )}
            </button>
          )}
          {canEdit && hasFiles && onDeleteSeasonFiles && (
            <button
              type="button"
              id={`season-${season.season_number}-delete-files`}
              className={`${TOOL} text-error`}
              aria-label={t("Delete season files")}
              title={t("Delete season files")}
              onClick={() => onDeleteSeasonFiles(season.season_number)}
            >
              <HeroIcon name="trash" className="h-4 w-4" />
            </button>
          )}
        </div>
      </div>
      {expanded && segments}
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
  onRescanSeason,
  rescanningSeason,
  segments,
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
  onRescanSeason?: (seasonNumber: number) => void;
  rescanningSeason?: number | null;
  segments?: (seasonNumber: number) => ReactNode;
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
          onRescanSeason={onRescanSeason}
          rescanning={rescanningSeason === s.season_number}
          segments={segments?.(s.season_number)}
          smartSpace={smartSpace}
        />
      ))}
    </div>
  );
}
