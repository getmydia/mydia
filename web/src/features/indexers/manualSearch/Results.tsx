import { type CSSProperties, type ReactNode, useState } from "react";
import { AudioBadge } from "../../../components/AudioBadge";
import { useT } from "../../../i18n";
import { failureReasonLabel } from "../../downloads/format";
import { HeroIcon } from "../../library/HeroIcon";
import type { ManualSearchResult, PriorAttempt } from "../api";
import {
  formatSize,
  infoPageUrl,
  qualityDescription,
  type SearchResult,
  type TrackerTerms,
  type Translate,
} from "../presentation";
import { type SortBy, sourcesOf } from "./filters";

/**
 * A row's live grab state from this dialog (Elixir's `:result_states` flags
 * `:downloading`, `:downloaded`, `:duplicate`, `:grab_failed`). It wins over the
 * row's recorded prior attempt.
 */
export type RowState =
  | { kind: "grabbing" }
  | { kind: "grabbed" }
  | { kind: "duplicate" }
  | { kind: "failed"; reason: string };

// One grid for the header and every row from `lg`, so the columns line up. Below
// `lg` the rows flow and the column cells give way to badges under the title.
const ROW_GRID = "lg:grid-cols-[3rem_minmax(0,1fr)_5rem_4.5rem_3.5rem_9rem_2.5rem]";
// The same with room for the "Choose files…" button beside Download.
const ROW_GRID_FILE_CHOICE = "lg:grid-cols-[3rem_minmax(0,1fr)_5rem_4.5rem_3.5rem_9rem_5.25rem]";

const ACTION = "max-sm:btn-square sm:btn-sm lg:btn-square";

function relativeShort(t: Translate, iso: string): string {
  const diff = Math.floor((Date.now() - new Date(iso).getTime()) / 1000);
  if (diff < 60) {
    return t.pt("relative time", "now");
  }
  if (diff < 3600) {
    return t("%{count}m", { count: Math.floor(diff / 60) });
  }
  if (diff < 86_400) {
    return t("%{count}h", { count: Math.floor(diff / 3600) });
  }
  if (diff < 2_592_000) {
    return t("%{count}d", { count: Math.floor(diff / 86_400) });
  }
  if (diff < 31_536_000) {
    return t("%{count}mo", { count: Math.floor(diff / 2_592_000) });
  }
  return t("%{count}y", { count: Math.floor(diff / 31_536_000) });
}

function failedAgoText(t: Translate, ago: string): string {
  return ago === t.pt("relative time", "now")
    ? t("Failed just now")
    : t("Failed %{ago} ago", { ago });
}

/** Blacklist reasons are machine slugs; failed downloads carry free text. */
function priorAttemptReason(t: Translate, attempt: PriorAttempt): string | null {
  if (!attempt.reason) {
    return null;
  }
  return attempt.kind === "blacklisted" ? failureReasonLabel(t, attempt.reason) : attempt.reason;
}

function seedersTitle(t: Translate, seeders: number | null | undefined): string {
  return seeders === null || seeders === undefined
    ? t("No seeder count (Usenet)")
    : t.nt("%{count} seeder", "%{count} seeders", seeders);
}

/** `format_seeders/1`: `12.3k`, `123k`, `1.2M`, cut off rather than rounded up. */
export function formatSeeders(seeders: number): string {
  const tenths = (unit: number, suffix: string) =>
    `${Math.floor(seeders / (unit / 10)) / 10}${suffix}`;
  if (seeders < 10_000) {
    return String(seeders);
  }
  if (seeders < 100_000) {
    return tenths(1_000, "k");
  }
  if (seeders < 1_000_000) {
    return `${Math.floor(seeders / 1_000)}k`;
  }
  return seeders < 10_000_000 ? tenths(1_000_000, "M") : `${Math.floor(seeders / 1_000_000)}M`;
}

type Tone = "high" | "mid" | "low" | "none";

/** No count (Usenet) is not the same as a measured 0. */
function seederTone(seeders: number | null | undefined): Tone {
  if (seeders === null || seeders === undefined) {
    return "none";
  }
  return seeders >= 50 ? "high" : seeders >= 10 ? "mid" : "low";
}

const SEEDS_BADGE: Record<Tone, string> = {
  high: "badge-success",
  mid: "badge-warning",
  low: "badge-error badge-outline",
  none: "badge-ghost",
};

const SEEDS_CIRCLE: Record<Tone, string> = {
  high: "bg-success/20 text-success",
  mid: "bg-warning/20 text-warning",
  low: "bg-base-300 text-base-content/70",
  none: "bg-base-300 text-base-content/70",
};

function Seeds({
  seeders,
  id,
  className = "",
}: {
  seeders: number | null | undefined;
  id?: string;
  className?: string;
}) {
  const t = useT();
  return (
    <span
      id={id}
      className={`badge badge-sm ${SEEDS_BADGE[seederTone(seeders)]} ${className}`}
      title={seedersTitle(t, seeders)}
    >
      {seeders === null || seeders === undefined ? (
        "—"
      ) : (
        <>
          <HeroIcon name="arrow-up" className="mr-0.5 h-3 w-3" />
          {formatSeeders(seeders)}
        </>
      )}
    </span>
  );
}

/** `TrackerTermsBadges`: what a tracker counts toward the ratio; the normal case shows nothing. */
function TermsBadges({ terms }: { terms: TrackerTerms | null | undefined }) {
  const t = useT();
  const down = terms?.download_volume_factor ?? null;
  const up = terms?.upload_volume_factor ?? null;
  const percent = down !== null && down > 0 ? Math.round(down * 100) : null;
  const multiplier = up !== null && up > 1 ? String(Math.round(up * 100) / 100) : null;
  return (
    <>
      {down === 0 && (
        <span
          className="badge badge-sm badge-success"
          title={t("Freeleech: the download does not count toward your ratio")}
        >
          {t("FL")}
        </span>
      )}
      {percent !== null && percent < 100 && (
        <span
          className="badge badge-sm badge-info"
          title={t("Only %{percent}% of the download counts toward your ratio", { percent })}
        >
          {percent}%
        </span>
      )}
      {multiplier !== null && (
        <span
          className="badge badge-sm badge-info"
          title={t("Uploads count %{multiplier} times toward your ratio", { multiplier })}
        >
          {t("%{multiplier}x up", { multiplier })}
        </span>
      )}
      {terms?.private === true && (
        <span className="badge badge-sm badge-ghost" title={t("Private tracker")}>
          <HeroIcon name="lock-closed" className="h-3 w-3" />
          <span className="sr-only">{t("Private tracker")}</span>
        </span>
      )}
    </>
  );
}

/**
 * The tracker a row names. One: a link to the release's page. Several, after the
 * search merged copies: a button with a menu of every tracker's page. The menu is
 * a native popover, so the scrolling results never clip it.
 */
function IndexerBadge({ id, result }: { id: string; result: SearchResult }) {
  const t = useT();
  const sources = sourcesOf(result);
  const first = sources[0];
  if (sources.length > 1) {
    const all = sources.map((source) => source.indexer).join(", ");
    const label = t("%{indexer} +%{count}", {
      indexer: result.indexer,
      count: sources.length - 1,
    });
    return (
      <>
        <button
          id={id}
          type="button"
          className="badge badge-outline badge-sm min-w-0 max-w-full cursor-pointer gap-1 transition-colors hover:border-primary hover:text-primary max-sm:min-h-6"
          popoverTarget={`${id}-menu`}
          style={{ anchorName: `--${id}` } as CSSProperties}
          title={all}
          aria-label={t("%{label}, trackers: %{indexers}", { label, indexers: all })}
        >
          <span className="truncate">{label}</span>
          <HeroIcon name="chevron-down" className="h-3 w-3 shrink-0" />
        </button>
        <ul
          id={`${id}-menu`}
          popover="auto"
          className="dropdown dropdown-end menu ms-0 w-64 whitespace-normal rounded-box border border-base-300 bg-base-100 p-2 shadow-lg before:hidden"
          style={{ positionAnchor: `--${id}`, positionTryFallbacks: "flip-block" } as CSSProperties}
        >
          {sources.map((source) => {
            const url = infoPageUrl(source.info_url);
            return (
              <li key={source.indexer} className={url ? undefined : "menu-disabled"}>
                {url ? (
                  <a href={url} target="_blank" rel="noopener noreferrer" className="gap-2">
                    <span className="min-w-0 break-words">{source.indexer}</span>
                    <HeroIcon name="arrow-top-right-on-square" className="h-3 w-3 shrink-0" />
                  </a>
                ) : (
                  <span className="break-words">{source.indexer}</span>
                )}
              </li>
            );
          })}
        </ul>
      </>
    );
  }
  const url = infoPageUrl(first?.info_url);
  if (!url) {
    return (
      <span
        id={id}
        className="badge badge-outline badge-sm min-w-0 max-w-full"
        title={result.indexer}
      >
        <span className="truncate">{result.indexer}</span>
      </span>
    );
  }
  return (
    <a
      id={id}
      href={url}
      target="_blank"
      rel="noopener noreferrer"
      className="badge badge-outline badge-sm min-w-0 max-w-full gap-1 transition-colors hover:border-primary hover:text-primary max-sm:min-h-6"
      title={t("View this release on %{indexer}", { indexer: result.indexer })}
    >
      <span className="truncate">{result.indexer}</span>
      <HeroIcon name="arrow-top-right-on-square" className="h-3 w-3 shrink-0" />
    </a>
  );
}

function ratioColor(ratio: number): string {
  return ratio >= 0.8 ? "text-success" : ratio >= 0.5 ? "text-warning" : "text-error";
}

/** `score_row/1`: one factor, coloured by how much of its maximum it earned. */
function ScoreRow({
  label,
  value,
  score,
  weight,
  max = 100,
}: {
  label: string;
  value?: string | null;
  score: number;
  weight?: number;
  max?: number;
}) {
  return (
    <div className="flex items-center justify-between gap-2">
      <div className="flex min-w-0 flex-1 items-center gap-2">
        <span className="whitespace-nowrap text-base-content/70">{label}:</span>
        <span className="truncate font-medium">{value ?? "-"}</span>
      </div>
      <div className="flex shrink-0 items-center gap-1.5">
        <span className={`w-8 text-right font-mono font-semibold ${ratioColor(score / max)}`}>
          {Math.trunc(score)}
        </span>
        {weight !== undefined && (
          <span className="w-8 text-[10px] text-base-content/50">({weight}%)</span>
        )}
      </div>
    </div>
  );
}

function PenaltyRow({ label, score }: { label: string; score: number }) {
  if (score >= 0) {
    return null;
  }
  return (
    <div className="flex items-center justify-between gap-2">
      <span className="min-w-0 flex-1 whitespace-nowrap text-base-content/70">{label}:</span>
      <span className="w-10 shrink-0 text-right font-mono font-semibold text-warning">
        −{Math.abs(Math.trunc(score))}
      </span>
    </div>
  );
}

function ScorePanel({ id, row }: { id: string; row: ManualSearchResult }) {
  const t = useT();
  const { breakdown, result } = row;
  const violation = row.limit_violation ?? breakdown.limit_violation;
  const divider = (label: string) => <div className="divider my-1 text-xs opacity-50">{label}</div>;
  return (
    <div id={id} className="mt-2 rounded-box bg-base-200 p-3">
      <h4 className="mb-2 text-sm font-semibold">{t("Score breakdown")}</h4>
      <div className="space-y-1.5 text-xs">
        <ScoreRow
          label={t("Resolution")}
          value={result.quality?.resolution}
          score={breakdown.quality}
          weight={60}
        />
        <ScoreRow label={t("Title match")} score={breakdown.title_match} weight={10} />
        <ScoreRow
          label={t("File Size")}
          value={`${(result.size / (1024 * 1024)).toFixed(1)} MB`}
          score={breakdown.size}
          weight={5}
        />
        {divider(t("Availability"))}
        <ScoreRow
          label={t("Seeders")}
          value={
            result.seeders === null || result.seeders === undefined
              ? t("No seeder count (Usenet)")
              : t.nt("%{count} peer", "%{count} peers", result.seeders)
          }
          score={breakdown.seeders}
          weight={30}
        />
        {breakdown.freeleech > 0 && (
          <ScoreRow label={t("Freeleech bonus")} score={breakdown.freeleech} max={10} />
        )}
        {(violation || breakdown.seeder_penalty < 0 || breakdown.identity_penalty < 0) && (
          <>
            {divider(t("Penalties"))}
            {violation && (
              <div className="py-1 text-xs text-warning">
                {t("Outside profile limits: %{violation}", { violation })}
              </div>
            )}
            <PenaltyRow label={t("Seeder penalty")} score={breakdown.seeder_penalty} />
            <PenaltyRow label={t("Identity mismatch")} score={breakdown.identity_penalty} />
          </>
        )}
      </div>
    </div>
  );
}

/** The row's one action: an icon on a phone and in the `lg` column, where its title names it. */
function GrabButton({
  id,
  state,
  prior,
  reason,
  disabled,
  onGrab,
  chooseFiles,
}: {
  id: string;
  state: RowState | undefined;
  prior: PriorAttempt | null | undefined;
  reason: string | null;
  disabled: boolean;
  onGrab: () => void;
  /** The "Choose files…" button, for a state that can still be grabbed. */
  chooseFiles: ReactNode;
}) {
  const t = useT();
  const button = (
    color: string,
    title: string,
    icon: ReactNode,
    label: string,
    // Undefined for a state that only reports.
    onClick?: () => void,
  ) => (
    <button
      type="button"
      id={onClick ? id : undefined}
      className={`btn ${color} ${ACTION} ${onClick ? "" : "btn-disabled"}`}
      title={title}
      disabled={!onClick || disabled}
      onClick={onClick}
    >
      {icon}
      <span className="hidden sm:inline lg:hidden">{label}</span>
    </button>
  );
  const icon = (name: string) => <HeroIcon name={name} className="h-4 w-4" />;
  const spinner = <span className="loading loading-spinner loading-xs" />;
  switch (state?.kind) {
    case "grabbed":
      return button("btn-success", t("Grabbed"), icon("check"), t("Grabbed"));
    case "duplicate":
      return button(
        "btn-ghost",
        t("Already downloading"),
        icon("check-circle"),
        t("Already downloading"),
      );
    case "grabbing":
      return button("btn-primary", t("Grabbing…"), spinner, t("Grabbing…"));
    default:
  }
  if (state || prior) {
    // A blacklist entry is not a failed download, and a manual grab overrides it.
    const blacklisted = !state && prior?.kind === "blacklisted";
    return (
      <>
        {chooseFiles}
        {button(
          "btn-error",
          !reason
            ? t("Download this release")
            : blacklisted
              ? t("Blacklisted: %{reason}. Click to grab it anyway.", { reason })
              : t("Failed: %{reason} — click to retry", { reason }),
          icon("exclamation-triangle"),
          blacklisted ? t("Grab anyway") : t("Failed — retry"),
          onGrab,
        )}
      </>
    );
  }
  return (
    <>
      {chooseFiles}
      {button(
        "btn-primary",
        t("Download this release"),
        icon("arrow-down-tray"),
        t("Download"),
        onGrab,
      )}
    </>
  );
}

function ReleaseRow({
  row,
  profile,
  state,
  canGrab,
  fileChoice,
  grabDisabled,
  onGrab,
  onChooseFiles,
}: {
  row: ManualSearchResult;
  profile: boolean;
  state: RowState | undefined;
  canGrab: boolean;
  fileChoice: boolean;
  grabDisabled: boolean;
  onGrab: () => void;
  onChooseFiles: () => void;
}) {
  const t = useT();
  const [explained, setExplained] = useState(false);
  const { result, breakdown } = row;
  const position = row.stream_position;
  const id = `manual-search-result-${position}`;
  const score = Math.trunc(row.score);
  const prior = state ? null : row.prior_attempt;
  const reason =
    state?.kind === "failed" ? state.reason : prior ? priorAttemptReason(t, prior) : null;
  return (
    <li
      id={id}
      className={`list-row border-b border-base-200 px-4 py-3 transition-colors last:border-b-0 hover:bg-base-200/50 lg:gap-3 ${fileChoice ? ROW_GRID_FILE_CHOICE : ROW_GRID}`}
    >
      {profile ? (
        <button
          type="button"
          className={`radial-progress cursor-pointer text-sm font-bold ${ratioColor(row.score / 100)}`}
          style={
            {
              "--value": Math.max(0, score),
              "--size": "3rem",
              "--thickness": "4px",
            } as CSSProperties
          }
          title={t("Show score breakdown")}
          aria-expanded={explained}
          aria-controls={`${id}-score`}
          onClick={() => setExplained((shown) => !shown)}
        >
          {score}
        </button>
      ) : (
        <div
          className={`flex h-12 w-12 items-center justify-center whitespace-nowrap rounded-full text-xs font-bold tracking-tight ${SEEDS_CIRCLE[seederTone(result.seeders)]}`}
          title={seedersTitle(t, result.seeders)}
        >
          {result.seeders === null || result.seeders === undefined ? (
            "—"
          ) : (
            <>
              <HeroIcon name="arrow-up" className="mr-px h-2.5 w-2.5" />
              {formatSeeders(result.seeders)}
            </>
          )}
        </div>
      )}
      <div className="list-col-grow min-w-0 flex-1">
        <div className="mb-2 text-sm font-medium leading-tight wrap-anywhere" title={result.title}>
          {result.title}
        </div>
        <div className="flex flex-wrap gap-1.5">
          <span className="badge badge-primary badge-sm">
            {qualityDescription(result.quality) ?? t("Unknown")}
          </span>
          <span className="badge badge-ghost badge-sm font-mono lg:hidden">
            {formatSize(result.size)}
          </span>
          <AudioBadge
            languages={breakdown.audio_languages}
            assumed={breakdown.audio_assumed}
            rank={breakdown.language_rank}
          />
          <Seeds seeders={result.seeders} className="lg:hidden" />
          <TermsBadges terms={result.terms} />
          <div className="min-w-0 max-w-full lg:hidden">
            <IndexerBadge id={`manual-search-indexer-inline-${position}`} result={result} />
          </div>
          {prior && (
            <span
              id={`manual-search-prior-${position}`}
              className="badge badge-error badge-outline badge-sm"
            >
              {prior.kind === "blacklisted"
                ? t("Blacklisted")
                : failedAgoText(t, relativeShort(t, prior.at))}
            </span>
          )}
        </div>
        {reason && <div className="mt-1 line-clamp-2 text-xs text-error">{reason}</div>}
        {row.limit_reason && (
          <div
            id={`manual-search-limit-${position}`}
            className="mt-1 flex items-center gap-1 text-xs text-warning"
          >
            <HeroIcon name="clock" className="h-3.5 w-3.5 shrink-0" />
            {row.limit_reason}
          </div>
        )}
        {profile && explained && <ScorePanel id={`${id}-score`} row={row} />}
      </div>
      <div className="hidden self-center font-mono text-sm lg:block">{formatSize(result.size)}</div>
      <div className="hidden self-center lg:block">
        <Seeds seeders={result.seeders} />
      </div>
      <div className="hidden self-center text-sm text-base-content/70 lg:block">
        {result.published_at && relativeShort(t, result.published_at)}
      </div>
      <div className="hidden min-w-0 self-center truncate text-sm lg:block">
        <IndexerBadge id={`manual-search-indexer-${position}`} result={result} />
      </div>
      <div className="flex items-center">
        {canGrab && (
          <GrabButton
            id={`manual-download-${position}`}
            state={state}
            prior={prior}
            reason={reason}
            disabled={grabDisabled}
            onGrab={onGrab}
            chooseFiles={
              fileChoice &&
              result.download_protocol !== "nzb" && (
                <button
                  type="button"
                  id={`choose-files-${position}`}
                  className={`btn btn-ghost ${ACTION} mr-1`}
                  title={t("Choose files…")}
                  disabled={grabDisabled}
                  onClick={onChooseFiles}
                >
                  <HeroIcon name="folder-open" className="h-4 w-4" />
                </button>
              )
            }
          />
        )}
      </div>
    </li>
  );
}

function SortHeader({
  label,
  value,
  sortBy,
  onSort,
}: {
  label: string;
  value: SortBy;
  sortBy: SortBy;
  onSort: (value: SortBy) => void;
}) {
  return (
    <button
      type="button"
      className={`flex cursor-pointer items-center gap-0.5 text-left hover:text-base-content ${
        sortBy === value ? "text-primary" : ""
      }`}
      aria-pressed={sortBy === value}
      onClick={() => onSort(value)}
    >
      {label}
      {sortBy === value && <HeroIcon name="chevron-down-mini" className="h-3 w-3" />}
    </button>
  );
}

/** `results_list/1`: the column header from `lg` and the result rows. */
export function ResultsList({
  rows,
  profile,
  sortBy,
  onSort,
  stateOf,
  canGrab,
  fileChoice,
  grabDisabled,
  onGrab,
  onChooseFiles,
}: {
  rows: ManualSearchResult[];
  /** Whether a quality profile scores the rows; without one seeders take the score's place. */
  profile: boolean;
  sortBy: SortBy;
  onSort: (value: SortBy) => void;
  stateOf: (row: ManualSearchResult) => RowState | undefined;
  canGrab: boolean;
  /** Whether the grab's client can choose files; torrents then get "Choose files…". */
  fileChoice: boolean;
  grabDisabled: boolean;
  onGrab: (row: ManualSearchResult) => void;
  onChooseFiles: (row: ManualSearchResult) => void;
}) {
  const t = useT();
  const header = (value: SortBy, label: string) => (
    <SortHeader value={value} label={label} sortBy={sortBy} onSort={onSort} />
  );
  return (
    <>
      <div
        id="manual-search-columns"
        className={`sticky top-0 z-10 hidden gap-3 border-b border-base-300 bg-base-100 px-4 py-2 text-xs font-semibold text-base-content/60 lg:grid ${fileChoice ? ROW_GRID_FILE_CHOICE : ROW_GRID}`}
      >
        {header("quality", profile ? t("Score") : t("Seeds"))}
        <span>{t("Release")}</span>
        {header("size", t("Size"))}
        {header("seeders", t("Seeds"))}
        {header("date", t("Age"))}
        <span>{t("Indexer")}</span>
        <span className="sr-only">{t("Action")}</span>
      </div>
      <ul id="manual-search-results" className="list bg-base-100">
        {rows.map((row) => (
          <ReleaseRow
            key={`${row.result.download_url}|${row.result.indexer}`}
            row={row}
            profile={profile}
            state={stateOf(row)}
            canGrab={canGrab}
            fileChoice={fileChoice}
            grabDisabled={grabDisabled}
            onGrab={() => onGrab(row)}
            onChooseFiles={() => onChooseFiles(row)}
          />
        ))}
      </ul>
    </>
  );
}
