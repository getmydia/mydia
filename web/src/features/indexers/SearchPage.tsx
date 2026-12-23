import { useQuery } from "@tanstack/react-query";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { type CSSProperties, type FormEvent, useEffect, useMemo, useState } from "react";
import { canEditMedia, useMe } from "../../app/auth";
import { useTimeDisplay } from "../../app/timeDisplay";
import { flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { formatDate } from "../accounts/adminUi";
import { HeroIcon } from "../library/HeroIcon";
import { type IndexerSearchResult, type ManualSearchResult, searchableIndexersQuery } from "./api";
import { IndexerSearchStatus } from "./manualSearch/IndexerSearchStatus";
import { useIndexerSearch } from "./manualSearch/useIndexerSearch";
import {
  formatSize,
  healthScore,
  indexerTypeBadgeClass,
  indexerTypeLabel,
  infoPageUrl,
  qualityBadges,
  qualityDescription,
  qualityScore,
  type ResultTypeKind,
  resultTypeBadgeClass,
  resultTypeLabel,
  resultTypeSourceHint,
  termsSummary,
} from "./presentation";
import { Dialog, useReleaseDownload } from "./ReleaseDownload";

type LibraryTypeFilter = "all" | "movies" | "series";
type QualityFilter = "" | "720p" | "1080p" | "2160p";
type SortBy = "quality" | "seeders" | "size" | "date";

const RESOLUTION_FILTER_ALIASES: Record<string, string> = { "2160p": "4k", "4k": "4k" };

function normalizeResolution(value: string): string {
  const lower = value.toLowerCase();
  return RESOLUTION_FILTER_ALIASES[lower] ?? lower;
}

function optionalFloat(value: string): number | null {
  const trimmed = value.trim();
  if (trimmed === "") {
    return null;
  }
  const parsed = Number(trimmed);
  return Number.isFinite(parsed) ? parsed : null;
}

function timestamp(value: string | null | undefined): number {
  if (!value) {
    return 0;
  }
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : 0;
}

function healthColorClass(score: number): string {
  if (score >= 0.7) {
    return "text-success";
  }
  if (score >= 0.4) {
    return "text-warning";
  }
  return "text-error";
}

function filterAndSort(
  rows: ManualSearchResult[],
  filters: {
    minSeeders: number;
    quality: QualityFilter;
    libraryType: LibraryTypeFilter;
    minSize: number | null;
    maxSize: number | null;
  },
  sortBy: SortBy,
): ManualSearchResult[] {
  const filtered = rows.filter(({ result, release_type }) => {
    if (filters.minSeeders > 0 && result.seeders !== null && result.seeders !== undefined) {
      if (result.seeders < filters.minSeeders) {
        return false;
      }
    }
    if (filters.quality !== "") {
      const resolution = result.quality?.resolution;
      if (!resolution) {
        return false;
      }
      if (normalizeResolution(resolution) !== normalizeResolution(filters.quality)) {
        return false;
      }
    }
    if (filters.libraryType !== "all") {
      if (release_type.kind !== filters.libraryType) {
        return false;
      }
    }
    if (filters.minSize !== null || filters.maxSize !== null) {
      const sizeGb = result.size / (1024 * 1024 * 1024);
      if (filters.minSize !== null && sizeGb < filters.minSize) {
        return false;
      }
      if (filters.maxSize !== null && sizeGb > filters.maxSize) {
        return false;
      }
    }
    return true;
  });
  return [...filtered].sort(({ result: a }, { result: b }) => {
    switch (sortBy) {
      case "quality":
        return (
          qualityScore(b.quality) - qualityScore(a.quality) || (b.seeders ?? 0) - (a.seeders ?? 0)
        );
      case "seeders":
        return (b.seeders ?? 0) - (a.seeders ?? 0);
      case "size":
        return b.size - a.size;
      case "date":
        return timestamp(b.published_at) - timestamp(a.published_at);
      default:
        return sortBy satisfies never;
    }
  });
}

export function SearchPage() {
  const t = useT();
  const navigate = useNavigate();
  const rawSearch = useSearch({ strict: false }) as Record<string, unknown>;
  const urlQuery = typeof rawSearch.q === "string" ? rawSearch.q : "";
  const q = urlQuery.trim();

  const [input, setInput] = useState(urlQuery);
  useEffect(() => {
    setInput(urlQuery);
  }, [urlQuery]);

  const [libraryType, setLibraryType] = useState<LibraryTypeFilter>("all");
  const [quality, setQuality] = useState<QualityFilter>("");
  const [minSeedersInput, setMinSeedersInput] = useState("0");
  const [minSize, setMinSize] = useState("");
  const [maxSize, setMaxSize] = useState("");
  const [sortBy, setSortBy] = useState<SortBy>("quality");
  const [selected, setSelected] = useState<Set<string> | null>(null);
  const [detail, setDetail] = useState<ManualSearchResult | null>(null);

  useEffect(() => {
    document.title = `${t("Search Media")} · Mydia`;
  }, [t]);

  const canDownload = canEditMedia(useMe().data?.role);
  const download = useReleaseDownload();
  const indexers = useQuery(searchableIndexersQuery());
  const available = useMemo(() => indexers.data ?? [], [indexers.data]);

  const effectiveSelected = useMemo(
    () => selected ?? new Set(available.map((item) => item.id)),
    [selected, available],
  );
  const selectedIds = useMemo(
    () => available.filter((item) => effectiveSelected.has(item.id)).map((item) => item.id),
    [available, effectiveSelected],
  );
  const allSelected = available.length > 0 && selectedIds.length === available.length;
  const minSeeders = Math.max(0, Math.trunc(Number(minSeedersInput) || 0));

  const { state: search, start, retry } = useIndexerSearch();
  const searching = search.status === "searching";
  const runSearch = (query: string) => {
    if (query !== "" && selectedIds.length > 0) {
      start({
        query,
        min_seeders: minSeeders,
        ...(allSelected ? {} : { indexer_ids: selectedIds }),
      });
    }
  };
  // The address names the search; changing a filter or the picked indexers
  // applies to the next one.
  // biome-ignore lint/correctness/useExhaustiveDependencies: one search per query, once the indexers are known
  useEffect(() => runSearch(q), [q, indexers.isSuccess]);

  const retryIndexer = (id: string, retestPaused: boolean) => {
    if (retestPaused && !canDownload) {
      flash("error", t("You do not have permission to manage downloads"));
      return;
    }
    retry(id, retestPaused);
  };

  const displayed = useMemo(
    () =>
      filterAndSort(
        search.results,
        {
          minSeeders,
          quality,
          libraryType,
          minSize: optionalFloat(minSize),
          maxSize: optionalFloat(maxSize),
        },
        sortBy,
      ),
    [search.results, minSeeders, quality, libraryType, minSize, maxSize, sortBy],
  );

  const toggleIndexer = (id: string) => {
    const next = new Set(effectiveSelected);
    if (next.has(id)) {
      next.delete(id);
    } else {
      next.add(id);
    }
    setSelected(next);
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const trimmed = input.trim();
    if (trimmed === "") {
      void navigate({ to: "/search", search: {} });
      return;
    }
    if (trimmed === urlQuery) {
      runSearch(trimmed);
      return;
    }
    void navigate({ to: "/search", search: { q: trimmed } });
  };

  return (
    <div className="flex h-full flex-col">
      <div className="mb-6 flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div>
          <h1 id="search-heading" className="text-3xl font-bold">
            {t("Search Media")}
          </h1>
          <p className="mt-1 text-base-content/70">
            {t("Search for movies and TV shows across your configured indexers")}
          </p>
        </div>
      </div>

      {indexers.isPending && (
        // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
        <span className="loading loading-spinner" aria-label={t("Loading...")} />
      )}
      {indexers.isError && (
        <div role="alert" className="alert alert-error mb-6">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {!indexers.isPending && !indexers.isError && available.length === 0 && (
        <div role="alert" className="alert alert-info mb-6">
          <HeroIcon name="information-circle" className="h-5 w-5" />
          <span>
            {t("No indexers configured.")}{" "}
            <Link to="/admin/indexers" className="link font-semibold">
              {t("Configure indexers")}
            </Link>{" "}
            {t("to enable searching.")}
          </span>
        </div>
      )}

      {available.length > 0 && (
        <div className="mb-6 flex flex-col gap-4 lg:flex-row">
          <form onSubmit={submit} id="indexer-search-form" className="flex-1">
            <div className="join w-full">
              <input
                type="text"
                value={input}
                placeholder={t("Search for movies, TV shows, or specific releases...")}
                className="input input-bordered join-item flex-1"
                onChange={(e) => setInput(e.target.value)}
              />
              <button
                type="submit"
                className="btn btn-primary join-item"
                disabled={searching || selectedIds.length === 0}
              >
                {searching ? (
                  <span className="loading loading-spinner loading-sm" />
                ) : (
                  <HeroIcon name="magnifying-glass" className="h-5 w-5" />
                )}
                <span className="hidden sm:inline">{t.pt("search", "Search")}</span>
              </button>
            </div>
          </form>

          <details className="dropdown dropdown-end">
            <summary className="btn btn-outline gap-2">
              <HeroIcon name="server" className="h-5 w-5" />
              {t("Indexers")}
              <span className="badge badge-primary badge-sm">
                {selectedIds.length}/{available.length}
              </span>
            </summary>
            <div className="dropdown-content card card-compact z-[1] w-72 border border-base-300 bg-base-100 p-2 shadow-lg">
              <div className="card-body">
                <div className="mb-2 flex items-center justify-between">
                  <span className="text-sm font-semibold">{t("Select Indexers")}</span>
                  <div className="flex gap-1">
                    <button
                      type="button"
                      className="btn btn-ghost btn-xs"
                      onClick={() => setSelected(new Set(available.map((item) => item.id)))}
                    >
                      {t("All")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-xs"
                      onClick={() => setSelected(new Set())}
                    >
                      {t("None")}
                    </button>
                  </div>
                </div>
                <div className="max-h-64 space-y-1 overflow-y-auto">
                  {available.map((item) => (
                    <label
                      key={item.id}
                      className="flex cursor-pointer items-center gap-2 rounded p-2 hover:bg-base-200"
                    >
                      <input
                        type="checkbox"
                        className="checkbox checkbox-primary checkbox-sm"
                        checked={effectiveSelected.has(item.id)}
                        onChange={() => toggleIndexer(item.id)}
                      />
                      <span className="flex-1 text-sm">{item.name}</span>
                      <span className={`badge badge-xs ${indexerTypeBadgeClass(item.type)}`}>
                        {item.type === "cardigann" ? "Cardigann" : indexerTypeLabel(t, item.type)}
                      </span>
                    </label>
                  ))}
                </div>
                {selectedIds.length === 0 && (
                  <div role="alert" className="alert alert-warning mt-2 py-2">
                    <HeroIcon name="exclamation-triangle" className="h-4 w-4" />
                    <span className="text-xs">{t("Select at least one indexer")}</span>
                  </div>
                )}
              </div>
            </div>
          </details>
        </div>
      )}

      {(q !== "" || searching) && (
        <div className="mb-6 flex flex-col gap-4 md:flex-row">
          <div id="search-filter-form" className="join flex-1">
            <select
              aria-label={t("Library type")}
              name="library_type"
              className="select select-bordered join-item"
              value={libraryType}
              onChange={(e) => setLibraryType(e.target.value as LibraryTypeFilter)}
            >
              <option value="all">{t("All Types")}</option>
              <option value="movies">{t("Movies")}</option>
              <option value="series">{t("TV Series")}</option>
            </select>
            <select
              aria-label={t("Quality")}
              name="quality"
              className="select select-bordered join-item"
              value={quality}
              onChange={(e) => setQuality(e.target.value as QualityFilter)}
            >
              <option value="">{t("All Quality")}</option>
              <option value="720p">720p</option>
              <option value="1080p">1080p</option>
              <option value="2160p">4K</option>
            </select>
            <input
              aria-label={t("Min seeders")}
              type="number"
              min="0"
              value={minSeedersInput}
              placeholder={t("Min seeders")}
              className="input input-bordered join-item w-32"
              onChange={(e) => setMinSeedersInput(e.target.value)}
            />
            <input
              aria-label={t("Min GB")}
              type="number"
              min="0"
              step="0.1"
              value={minSize}
              placeholder={t("Min GB")}
              className="input input-bordered join-item w-28"
              onChange={(e) => setMinSize(e.target.value)}
            />
            <input
              aria-label={t("Max GB")}
              type="number"
              min="0"
              step="0.1"
              value={maxSize}
              placeholder={t("Max GB")}
              className="input input-bordered join-item w-28"
              onChange={(e) => setMaxSize(e.target.value)}
            />
          </div>
          <select
            aria-label={t("Sort")}
            name="sort_by"
            className="select select-bordered"
            value={sortBy}
            onChange={(e) => setSortBy(e.target.value as SortBy)}
          >
            <option value="quality">{t("Quality (Best)")}</option>
            <option value="seeders">{t("Seeders (Most)")}</option>
            <option value="size">{t("Size (Largest)")}</option>
            <option value="date">{t("Date (Newest)")}</option>
          </select>
        </div>
      )}

      {searching && displayed.length === 0 && (
        <div id="search-loading-state" className="card bg-base-100 shadow-lg">
          <div className="card-body flex flex-col items-center justify-center py-16">
            <span className="loading loading-spinner loading-lg mb-4 text-primary" />
            <h3 className="mb-2 text-xl font-semibold text-base-content/70">
              {t("Searching indexers...")}
            </h3>
            <p className="text-base-content/50">{t("Results appear as each indexer responds")}</p>
          </div>
        </div>
      )}

      {q === "" && !searching && (
        <div className="card bg-base-100 shadow-lg">
          <div className="card-body flex flex-col items-center justify-center py-16">
            <HeroIcon name="magnifying-glass" className="mb-4 h-16 w-16 text-base-content/30" />
            <h3 className="mb-2 text-xl font-semibold text-base-content/70">
              {t("Search for Media")}
            </h3>
            <p className="max-w-md text-center text-base-content/50">
              {t(
                "Enter a movie or TV show name above to find available releases from your configured indexers",
              )}
            </p>
          </div>
        </div>
      )}

      {q !== "" && (
        <IndexerSearchStatus
          indexers={Object.values(search.indexers)}
          cardigann={search.cardigann}
          onRetry={retryIndexer}
        />
      )}

      {search.status === "error" && (
        <div role="alert" className="alert alert-error mb-6">
          <span>
            {t("Search failed: %{reason}", {
              reason: search.error ? serverText(search.error) : t("Unknown error"),
            })}
          </span>
          <button type="button" className="btn btn-sm" onClick={() => runSearch(q)}>
            {t("Retry")}
          </button>
        </div>
      )}

      {q !== "" && search.status === "done" && displayed.length === 0 && (
        <div className="card bg-base-100 shadow-lg">
          <div className="card-body flex flex-col items-center justify-center py-16">
            <HeroIcon name="exclamation-circle" className="mb-4 h-16 w-16 text-base-content/30" />
            <h3 className="mb-2 text-xl font-semibold text-base-content/70">
              {t("No Results Found")}
            </h3>
            <p className="mb-4 max-w-md text-center text-base-content/50">
              {t('No releases found for "%{query}"', { query: q })}
            </p>
            <div className="text-sm text-base-content/60">
              <p>{t("Try:")}</p>
              <ul className="mt-2 list-inside list-disc space-y-1">
                <li>{t("Using different keywords or spelling")}</li>
                <li>{t("Removing or adjusting filters")}</li>
                <li>{t("Checking that your indexers are enabled")}</li>
              </ul>
            </div>
          </div>
        </div>
      )}

      {q !== "" && displayed.length > 0 && (
        <div className="card overflow-hidden bg-base-100 shadow-lg">
          <div className="flex items-center justify-between border-b border-base-300 bg-base-200 px-4 py-3">
            <span id="search-results-count" className="text-sm font-medium">
              {t.nt(
                '%{count} result for "%{query}"',
                '%{count} results for "%{query}"',
                displayed.length,
                { query: q },
              )}
            </span>
          </div>
          <div className="overflow-x-auto">
            <table className="table table-zebra w-full table-fixed">
              <thead>
                <tr className="bg-base-200">
                  <th className="w-[50%]">{t.pt("release", "Release")}</th>
                  <th className="w-[10%]">{t("Size")}</th>
                  <th className="hidden w-[15%] md:table-cell">{t("Health")}</th>
                  <th className="hidden w-[15%] lg:table-cell">{t("Source")}</th>
                  <th className="w-[10%] text-right">{t("Actions")}</th>
                </tr>
              </thead>
              <tbody id="search-results">
                {displayed.map((row) => (
                  <ResultRow
                    key={`${row.result.download_url}|${row.result.indexer}`}
                    row={row}
                    canDownload={canDownload}
                    adding={download.addingUrl === row.result.download_url}
                    onSelect={() => setDetail(row)}
                    onDownload={() => download.open(row)}
                  />
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {detail && (
        <ResultDetailModal
          row={detail}
          canDownload={canDownload}
          onDownload={() => {
            setDetail(null);
            download.open(detail);
          }}
          onClose={() => setDetail(null)}
        />
      )}
      {download.dialogs}
    </div>
  );
}

const TYPE_ICONS: Record<ResultTypeKind, string> = {
  movies: "film",
  series: "tv",
  unknown: "question-mark-circle",
};

function HealthRing({ result, large = false }: { result: IndexerSearchResult; large?: boolean }) {
  const score = healthScore(result);
  const percent = Math.trunc(score * 100);
  return (
    <div
      className={`radial-progress ${healthColorClass(score)}`}
      style={
        {
          "--value": percent,
          "--size": large ? "4rem" : "3rem",
          "--thickness": large ? "4px" : "3px",
        } as CSSProperties
      }
      role="progressbar"
      aria-valuenow={percent}
      aria-valuemin={0}
      aria-valuemax={100}
    >
      <span className={`font-semibold ${large ? "text-sm" : "text-xs"}`}>{percent}%</span>
    </div>
  );
}

/** The indexer a release came from, linking to its page there when it has one. */
function IndexerBadge({ result, small = false }: { result: IndexerSearchResult; small?: boolean }) {
  const t = useT();
  const url = infoPageUrl(result.info_url);
  const className = `badge badge-outline ${small ? "badge-sm" : ""}`;
  if (!url) {
    return <span className={className}>{result.indexer}</span>;
  }
  return (
    <a
      href={url}
      target="_blank"
      rel="noopener noreferrer"
      className={`${className} gap-1 transition-colors hover:border-primary hover:text-primary`}
      title={t("View this release on %{indexer}", { indexer: result.indexer })}
    >
      {result.indexer}
      <HeroIcon name="arrow-top-right-on-square" className="h-3 w-3" />
    </a>
  );
}

function ResultRow({
  row: { result, release_type: type },
  canDownload,
  adding,
  onSelect,
  onDownload,
}: {
  row: ManualSearchResult;
  canDownload: boolean;
  adding: boolean;
  onSelect: () => void;
  onDownload: () => void;
}) {
  const t = useT();
  const display = useTimeDisplay();
  const typeLabel = `${resultTypeLabel(t, type.kind)}${type.source === "title" ? "?" : ""}`;
  const typeHint = resultTypeSourceHint(t, type.source);
  const sources = result.sources ?? [];
  const isUsenet = result.download_protocol === "nzb";

  return (
    <tr className="hover">
      <td className="max-w-0">
        <div className="flex min-w-0 flex-col gap-1">
          <button
            type="button"
            className="cursor-pointer truncate text-left text-sm font-semibold hover:text-primary"
            title={result.title}
            onClick={onSelect}
          >
            {result.title}
          </button>
          <div className="flex flex-wrap gap-1">
            {qualityBadges(result.quality).map((badge) => (
              <span key={badge.text} className={`badge badge-xs ${badge.color}`}>
                {badge.text}
              </span>
            ))}
          </div>
          {/* The columns a narrow screen hides. */}
          <div className="mt-1 flex flex-wrap gap-2 md:hidden">
            <span
              className={`badge badge-xs gap-0.5 ${resultTypeBadgeClass(type.kind)}`}
              title={typeHint}
            >
              <HeroIcon name={TYPE_ICONS[type.kind]} className="h-3 w-3" />
              {typeLabel}
            </span>
            {isUsenet ? (
              <span className="badge badge-info badge-xs">Usenet</span>
            ) : (
              <span className="badge badge-ghost badge-xs">
                <HeroIcon name="arrow-up" className="mr-1 h-3 w-3" /> {result.seeders ?? 0}
                <span className="mx-1 text-base-content/30">/</span>
                <HeroIcon name="arrow-down" className="mr-1 h-3 w-3" /> {result.leechers ?? 0}
              </span>
            )}
            <span className="badge badge-outline badge-xs">{result.indexer}</span>
          </div>
        </div>
      </td>
      <td className="align-top">
        <div className="font-mono text-sm text-base-content/70">{formatSize(result.size)}</div>
      </td>
      <td className="hidden md:table-cell">
        {isUsenet ? (
          <span className="badge badge-info badge-sm">Usenet</span>
        ) : (
          <div className="flex items-center gap-3">
            <HealthRing result={result} />
            <div className="flex flex-col gap-0.5">
              <div className="flex items-center gap-1.5">
                <HeroIcon name="arrow-up" className="h-3.5 w-3.5 text-success" />
                <span className="text-sm font-semibold text-success">{result.seeders ?? 0}</span>
              </div>
              <div className="flex items-center gap-1.5">
                <HeroIcon name="arrow-down" className="h-3.5 w-3.5 text-base-content/50" />
                <span className="text-sm text-base-content/70">{result.leechers ?? 0}</span>
              </div>
            </div>
          </div>
        )}
      </td>
      <td className="hidden lg:table-cell">
        <div className="flex flex-col gap-1">
          <div className="flex flex-wrap gap-1">
            <span className={`badge badge-sm ${resultTypeBadgeClass(type.kind)}`} title={typeHint}>
              {typeLabel}
            </span>
            <IndexerBadge result={result} small />
            {sources.length > 1 && (
              <span
                className="badge badge-info badge-sm"
                title={sources.map((source) => source.indexer).join(", ")}
              >
                {t.nt("%{count} source", "%{count} sources", sources.length)}
              </span>
            )}
          </div>
          {result.published_at && (
            <span className="text-xs text-base-content/60">
              {formatDate(result.published_at, display)}
            </span>
          )}
        </div>
      </td>
      <td className="text-right">
        {canDownload ? (
          <button
            type="button"
            className="btn btn-primary btn-sm"
            title={t("Download to library")}
            aria-label={t("Download to library")}
            disabled={adding}
            onClick={onDownload}
          >
            {adding ? (
              <span className="loading loading-spinner loading-sm" />
            ) : (
              <HeroIcon name="arrow-down-tray" className="h-4 w-4" />
            )}
          </button>
        ) : (
          <div className="tooltip tooltip-left" data-tip={t("Please use the request system")}>
            <button
              type="button"
              className="btn btn-ghost btn-sm"
              aria-label={t("Please use the request system")}
              disabled
            >
              <HeroIcon name="lock-closed" className="h-4 w-4" />
            </button>
          </div>
        )}
      </td>
    </tr>
  );
}

function ResultDetailModal({
  row: { result, release_type: type },
  canDownload,
  onDownload,
  onClose,
}: {
  row: ManualSearchResult;
  canDownload: boolean;
  onDownload: () => void;
  onClose: () => void;
}) {
  const t = useT();
  const display = useTimeDisplay();
  const isUsenet = result.download_protocol === "nzb";
  const description = qualityDescription(result.quality) ?? t("Unknown");
  const badges = qualityBadges(result.quality);
  const sources =
    result.sources && result.sources.length > 0
      ? result.sources
      : [{ indexer: result.indexer, info_url: result.info_url ?? null }];

  return (
    <Dialog
      id="search-result-detail"
      className="max-w-3xl"
      title={<span className="break-all">{result.title}</span>}
      onClose={onClose}
    >
      <div className="mb-6 grid grid-cols-2 gap-4 md:grid-cols-4">
        <div className="stat rounded-lg bg-base-200 p-4">
          <div className="stat-title text-xs">{t("Quality")}</div>
          <div className="stat-value whitespace-normal text-base">
            <span className="badge badge-primary whitespace-normal rounded-lg py-0.5 text-left leading-snug">
              {description}
            </span>
          </div>
          {badges.length > 0 && (
            <div className="mt-2 flex flex-wrap gap-1">
              {badges.map((badge) => (
                <span key={badge.text} className={`badge badge-xs ${badge.color}`}>
                  {badge.text}
                </span>
              ))}
            </div>
          )}
        </div>
        <div className="stat rounded-lg bg-base-200 p-4">
          <div className="stat-title text-xs">{t("Size")}</div>
          <div className="stat-value font-mono text-lg">{formatSize(result.size)}</div>
        </div>
        <div className="stat rounded-lg bg-base-200 p-4">
          {isUsenet ? (
            <>
              <div className="stat-title text-xs">{t("Protocol")}</div>
              <div className="stat-value text-lg">
                <span className="badge badge-info">Usenet</span>
              </div>
            </>
          ) : (
            <>
              <div className="stat-title text-xs">{t("Health")}</div>
              <div className="stat-value text-lg">
                <HealthRing result={result} large />
              </div>
            </>
          )}
        </div>
        <div className="stat rounded-lg bg-base-200 p-4">
          <div className="stat-title text-xs">{t("Source")}</div>
          <div className="stat-value text-base">
            <IndexerBadge result={result} />
          </div>
        </div>
      </div>

      {!isUsenet && (
        <div className="mb-6 grid grid-cols-2 gap-4">
          <div className="flex items-center gap-3 rounded-lg bg-base-200 p-4">
            <HeroIcon name="arrow-up" className="h-8 w-8 text-success" />
            <div>
              <div className="text-xs text-base-content/70">{t("Seeders")}</div>
              <div className="text-2xl font-bold text-success">{result.seeders ?? 0}</div>
            </div>
          </div>
          <div className="flex items-center gap-3 rounded-lg bg-base-200 p-4">
            <HeroIcon name="arrow-down" className="h-8 w-8 text-primary" />
            <div>
              <div className="text-xs text-base-content/70">{t("Leechers")}</div>
              <div className="text-2xl font-bold text-primary">{result.leechers ?? 0}</div>
            </div>
          </div>
        </div>
      )}

      <div className="mb-6 space-y-3 text-sm">
        <div className="flex items-center gap-2">
          <HeroIcon name={TYPE_ICONS[type.kind]} className="h-5 w-5 text-base-content/50" />
          <span className="text-base-content/70">{t("Downloads to:")}</span>
          <span
            className={`badge gap-1 ${resultTypeBadgeClass(type.kind)}`}
            title={resultTypeSourceHint(t, type.source)}
          >
            <HeroIcon name={TYPE_ICONS[type.kind]} className="h-4 w-4" />
            {resultTypeLabel(t, type.kind)}
          </span>
        </div>
        {result.published_at && (
          <div className="flex items-center gap-2">
            <HeroIcon name="calendar" className="h-5 w-5 text-base-content/50" />
            <span className="text-base-content/70">{t("Published:")}</span>
            <span className="font-semibold">{formatDate(result.published_at, display)}</span>
          </div>
        )}
        <div className="flex items-center gap-2">
          <HeroIcon name="server" className="h-5 w-5 text-base-content/50" />
          <span className="text-base-content/70">{t("Indexer:")}</span>
          <span className="font-semibold">{result.indexer}</span>
        </div>
        {result.category !== null && result.category !== undefined && (
          <div className="flex items-center gap-2">
            <HeroIcon name="tag" className="h-5 w-5 text-base-content/50" />
            <span className="text-base-content/70">{t("Category:")}</span>
            <span className="font-semibold">{result.category}</span>
          </div>
        )}
        {sources.length > 1 && (
          <div className="flex items-start gap-2">
            <span className="text-base-content/70">{t("Sources")}:</span>
            <span className="font-semibold">
              {sources.map((source) => source.indexer).join(", ")}
            </span>
          </div>
        )}
        {result.terms && (
          <div className="flex items-center gap-2">
            <span className="text-base-content/70">{t("Tracker terms")}:</span>
            <span className="font-semibold">{termsSummary(t, result.terms)}</span>
          </div>
        )}
      </div>

      <div className="modal-action flex gap-2">
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Cancel")}
        </button>
        {canDownload ? (
          <button type="button" className="btn btn-primary" onClick={onDownload}>
            <HeroIcon name="arrow-down-tray" className="h-5 w-5" /> {t("Download")}
          </button>
        ) : (
          <div role="alert" className="alert alert-info flex-1">
            <HeroIcon name="information-circle" className="h-5 w-5" />
            <span className="text-sm">
              {t("Please use the request system to add media to the library")}
            </span>
          </div>
        )}
      </div>
    </Dialog>
  );
}
