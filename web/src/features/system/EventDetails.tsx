import type { ReactNode } from "react";
import type { components } from "../../api/schema";
import { AudioBadge } from "../../components/AudioBadge";
import { HeroIcon } from "../../components/HeroIcon";
import { useT } from "../../i18n";

type ActivityView = components["schemas"]["ActivityView"];
type T = ReturnType<typeof useT>;
type Dict = Record<string, unknown>;

const isDict = (v: unknown): v is Dict => typeof v === "object" && v !== null && !Array.isArray(v);
const present = (v: unknown) => v !== null && v !== undefined;
const text = (v: unknown) => (typeof v === "string" ? v : String(v ?? ""));

/** Elixir's `String.replace("_", " ") |> String.capitalize()`. */
const humanize = (key: string) => {
  const words = key.replaceAll("_", " ").toLowerCase();
  return words.charAt(0).toUpperCase() + words.slice(1);
};

/** `format_filter_stat_label/1`. */
function filterLabel(t: T, key: string): string {
  switch (key) {
    case "total_results":
      return t("Total");
    case "below_quality_threshold":
      return t("Below quality");
    case "no_valid_season_packs":
      return t("No season packs");
    case "individual_episode":
      return t.pt("tv", "Episode");
    case "missing_season_marker":
      return t("No season");
    case "blocked_tag":
      return t("Blocked");
    case "invalid":
      return t("Invalid");
    case "title_mismatch":
      return t("Wrong title");
    case "year_mismatch":
      return t("Wrong year");
    default:
      return humanize(key);
  }
}

/** `format_breakdown_label/1`. */
function breakdownLabel(t: T, key: string): string {
  switch (key) {
    case "quality":
      return t("Quality");
    case "seeders":
      return t("Seeders");
    case "size":
      return t("Size");
    case "age":
      return t("Age");
    case "tag_bonus":
      return t("Tag bonus");
    case "preferred_tags":
      return t("Preferred");
    case "blocked_tags":
      return t("Blocked");
    case "custom_format":
    case "custom_format_score":
      return t("Custom format");
    case "title_relevance":
    case "title_match":
      return t("Title match");
    case "size_penalty":
      return t("Size penalty");
    case "seeder_penalty":
      return t("Seeder penalty");
    case "identity_penalty":
      return t("Identity mismatch");
    case "language_rank":
      return t("Language rank");
    case "language_matches":
      return t("Language matches");
    case "audio_languages":
      return t("Audio");
    case "audio_assumed":
      return t("Audio assumed");
    default:
      return humanize(key);
  }
}

/** `format_breakdown_value/1`: a list joined with `+`, a fraction with one decimal. */
function breakdownValue(value: unknown): string {
  if (Array.isArray(value)) {
    return value.map(text).join("+");
  }
  return typeof value === "number" && !Number.isInteger(value) ? value.toFixed(1) : text(value);
}

/** `format_penalty_summary/1`. */
function penaltySummary(t: T, penalties: unknown): string {
  return Object.entries(isDict(penalties) ? penalties : {})
    .filter((e): e is [string, number] => typeof e[1] === "number" && e[1] < 0)
    .map(([key, value]) => `${breakdownLabel(t, key)}: ${Math.trunc(value)}`)
    .join(", ");
}

/** `has_search_details?/1`. */
export function hasSearchDetails(event: ActivityView): boolean {
  const m = event.metadata as Dict;
  return (
    event.category === "search" &&
    ["query", "results_count", "filter_stats", "breakdown"].some((k) => present(m[k]))
  );
}

/** `has_job_failure_details?/1`. */
export function hasJobFailureDetails(event: ActivityView): boolean {
  const m = event.metadata as Dict;
  return (
    event.type === "job.failed" && ["stacktrace", "queue", "attempt"].some((k) => present(m[k]))
  );
}

function Disclosure({ label, children }: { label: string; children: ReactNode }) {
  return (
    <details className="group mt-3">
      <summary className="flex cursor-pointer items-center gap-1.5 text-sm text-base-content/60 hover:text-base-content">
        <HeroIcon
          name="chevron-right"
          className="h-4 w-4 transition-transform group-open:rotate-90"
        />
        {label}
      </summary>
      <div className="mt-3 ml-5 space-y-3">{children}</div>
    </details>
  );
}

function Fact({ icon, label, children }: { icon: string; label: string; children: ReactNode }) {
  return (
    <div className="flex items-center gap-1.5">
      <HeroIcon name={icon} className="h-4 w-4 text-base-content/40" />
      <span className="text-base-content/60">{label}</span>
      <span className="font-medium">{children}</span>
    </div>
  );
}

function ResultStatus({ result }: { result: Dict }) {
  const t = useT();
  if (result.status === "rejected") {
    const reason = text(result.rejection_reason);
    return (
      <span className="badge badge-error badge-xs" title={reason}>
        {filterLabel(t, reason.split(":")[0] ?? "")}
      </span>
    );
  }
  if (result.penalized) {
    return (
      <span className="badge badge-warning badge-xs" title={penaltySummary(t, result.penalties)}>
        {t("Penalized")}
      </span>
    );
  }
  return <span className="badge badge-success badge-xs">{t("OK")}</span>;
}

/** The releases a search saw; `selected` marks the one it took. */
function ResultsTable({ results, selected }: { results: unknown[]; selected?: unknown }) {
  const t = useT();
  return (
    <div className="max-h-48 overflow-y-auto rounded-lg border border-base-200">
      <table className="table table-sm table-zebra">
        <thead className="sticky top-0 bg-base-200">
          <tr>
            <th>{t.pt("release", "Release")}</th>
            <th>{t("Audio")}</th>
            <th className="text-right">{t("Score")}</th>
            <th className="text-right">{t("Seeds")}</th>
            <th>{t("Status")}</th>
          </tr>
        </thead>
        <tbody>
          {results.filter(isDict).map((r, i) => {
            const isSelected = present(selected) && r.title === selected;
            return (
              // biome-ignore lint/suspicious/noArrayIndexKey: one event's stored result list, read-only and in a fixed order; titles repeat across indexers
              <tr key={i} className={isSelected ? "bg-success/5" : undefined}>
                <td className="max-w-xs truncate" title={text(r.title)}>
                  {isSelected && (
                    <HeroIcon name="check" className="mr-1 inline h-4 w-4 text-success" />
                  )}
                  {text(r.title)}
                </td>
                <td>
                  <AudioBadge
                    languages={Array.isArray(r.audio_languages) ? r.audio_languages.map(text) : []}
                    assumed={r.audio_assumed === true}
                    rank={typeof r.language_rank === "number" ? r.language_rank : null}
                  />
                </td>
                <td className="text-right font-mono text-sm">{Number(r.score ?? 0).toFixed(1)}</td>
                <td className="text-right font-mono text-sm">{text(r.seeders)}</td>
                <td>
                  <ResultStatus result={r} />
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function FilterStats({ stats }: { stats: Dict }) {
  const t = useT();
  const badges = (entries: Dict, style: string) => (
    <div className="flex flex-wrap gap-1.5">
      {Object.entries(entries).map(([key, value]) => (
        <span key={key} className={`badge badge-sm ${style}`}>
          {filterLabel(t, key)}: {text(value)}
        </span>
      ))}
    </div>
  );
  if (!isDict(stats.rejection_counts)) {
    return badges(stats, "badge-ghost");
  }
  return (
    <>
      {badges(stats.rejection_counts, "badge-warning badge-outline")}
      {Array.isArray(stats.results) && stats.results.length > 0 && (
        <ResultsTable results={stats.results} />
      )}
    </>
  );
}

/** The expandable search details: query, counts, rejections, score and every release seen. */
export function SearchDetails({ event }: { event: ActivityView }) {
  const t = useT();
  const m = event.metadata as Dict;
  const allResults = isDict(m.all_results) ? m.all_results.results : undefined;
  return (
    <Disclosure label={t("View search details")}>
      {present(m.query) && (
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-sm text-base-content/60">{t("Query:")}</span>
          <code className="rounded bg-base-200 px-2 py-0.5 font-mono text-sm">{text(m.query)}</code>
        </div>
      )}
      {(present(m.results_count) || present(m.indexers_searched)) && (
        <div className="flex flex-wrap gap-3 text-sm">
          {present(m.indexers_searched) && (
            <Fact icon="server-stack" label={t("Indexers:")}>
              {text(m.indexers_searched)}
            </Fact>
          )}
          {present(m.results_count) && (
            <Fact icon="document-text" label={t("Results:")}>
              {text(m.results_count)}
            </Fact>
          )}
        </div>
      )}
      {isDict(m.filter_stats) && <FilterStats stats={m.filter_stats} />}
      {isDict(m.breakdown) && (
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-sm text-base-content/60">{t("Score:")}</span>
          <span className="badge badge-primary font-mono">{text(m.score)}</span>
          {Object.entries(m.breakdown).map(([key, value]) => (
            <span
              key={key}
              className={`badge badge-outline badge-sm ${
                typeof value === "number" && value > 0 ? "badge-success" : "badge-ghost"
              }`}
            >
              {breakdownLabel(t, key)}: {breakdownValue(value)}
            </span>
          ))}
        </div>
      )}
      {present(m.selected_release) && (
        <div className="alert alert-success alert-soft items-start">
          <HeroIcon name="check-circle" className="h-5 w-5 flex-shrink-0" />
          <div className="min-w-0">
            <div className="text-sm font-medium">{t("Selected Release")}</div>
            <div className="mt-0.5 text-sm break-all text-base-content">
              {text(m.selected_release)}
            </div>
          </div>
        </div>
      )}
      {Array.isArray(allResults) && (
        <ResultsTable results={allResults} selected={m.selected_release} />
      )}
    </Disclosure>
  );
}

/** The expandable details of a failed job: queue, attempt, error, stacktrace and arguments. */
export function JobFailureDetails({ event }: { event: ActivityView }) {
  const t = useT();
  const m = event.metadata as Dict;
  return (
    <Disclosure label={t("View error details")}>
      <div className="flex flex-wrap gap-3 text-sm">
        {present(m.queue) && (
          <Fact icon="queue-list" label={t.pt("job queue", "Queue:")}>
            {text(m.queue)}
          </Fact>
        )}
        {present(m.attempt) && (
          <Fact icon="arrow-path" label={t("Attempt:")}>
            {text(m.attempt)}/{text(m.max_attempts ?? "?")}
          </Fact>
        )}
      </div>
      {present(m.error_message) && (
        <div role="alert" className="alert alert-error alert-soft items-start">
          <HeroIcon name="x-circle" className="h-5 w-5 flex-shrink-0" />
          <div className="min-w-0">
            <div className="mb-1 text-sm font-medium">{t("Error")}</div>
            <code className="text-sm break-all whitespace-pre-wrap text-base-content">
              {text(m.error_message)}
            </code>
          </div>
        </div>
      )}
      {present(m.stacktrace) && (
        <div className="rounded-lg bg-base-200 p-3">
          <div className="mb-2 text-sm font-medium text-base-content/70">{t("Stacktrace")}</div>
          <pre className="overflow-x-auto font-mono text-xs whitespace-pre-wrap text-base-content/60">
            {text(m.stacktrace)}
          </pre>
        </div>
      )}
      {isDict(m.args) && Object.keys(m.args).length > 0 && (
        <details className="group/args">
          <summary className="flex cursor-pointer items-center gap-1.5 text-sm text-base-content/50 hover:text-base-content">
            <HeroIcon
              name="chevron-right"
              className="h-3 w-3 transition-transform group-open/args:rotate-90"
            />
            {t("Job arguments")}
          </summary>
          <div className="mt-2 overflow-x-auto rounded bg-base-200 p-2 font-mono text-xs">
            <pre>{JSON.stringify(m.args, null, 2)}</pre>
          </div>
        </details>
      )}
    </Disclosure>
  );
}
