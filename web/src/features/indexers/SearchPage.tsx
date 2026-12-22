import { useQuery } from "@tanstack/react-query";
import { Link, useNavigate, useSearch } from "@tanstack/react-router";
import { type FormEvent, useEffect, useMemo, useState } from "react";
import { atLeast, useMe } from "../../app/auth";
import { useTimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { formatDate, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import { definitionsQuery, type IndexerSearchResult, indexersQuery, searchQuery } from "./api";
import {
  detectResultType,
  errorText,
  formatSize,
  healthScore,
  indexerTypeBadgeClass,
  indexerTypeLabel,
  infoPageUrl,
  qualityBadges,
  qualityDescription,
  qualityScore,
  resultTypeBadgeClass,
  resultTypeLabel,
  resultTypeSourceHint,
  type Translate,
  termsSummary,
} from "./presentation";

type LibraryTypeFilter = "all" | "movies" | "series";
type QualityFilter = "" | "720p" | "1080p" | "2160p";
type SortBy = "quality" | "seeders" | "size" | "date";

type SelectableIndexer = { id: string; name: string; type: string };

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

function indexerTypeLabelForSearch(t: Translate, type: string): string {
  if (type === "cardigann") {
    return "Cardigann";
  }
  return indexerTypeLabel(t, type);
}

function filterAndSort(
  results: IndexerSearchResult[],
  filters: {
    minSeeders: number;
    quality: QualityFilter;
    libraryType: LibraryTypeFilter;
    minSize: number | null;
    maxSize: number | null;
  },
  sortBy: SortBy,
): IndexerSearchResult[] {
  const filtered = results.filter((result) => {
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
      if (detectResultType(result).kind !== filters.libraryType) {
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
  return [...filtered].sort((a, b) => {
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
  const [detail, setDetail] = useState<IndexerSearchResult | null>(null);

  useEffect(() => {
    document.title = `${t("Search Media")} · Mydia`;
  }, [t]);

  const me = useMe();
  const canListDefinitions = atLeast(me.data?.role, "admin");
  const indexers = useQuery(indexersQuery());
  const definitions = useQuery({ ...definitionsQuery(true), enabled: canListDefinitions });

  const available = useMemo<SelectableIndexer[]>(() => {
    const configs = (indexers.data ?? [])
      .filter((item) => item.enabled)
      .map((item) => ({ id: item.id, name: item.name, type: item.type }));
    const cardigann = canListDefinitions
      ? (definitions.data ?? [])
          .filter((definition) => definition.enabled)
          .map((definition) => ({
            id: definition.id,
            name: definition.name,
            type: "cardigann",
          }))
      : [];
    return [...configs, ...cardigann];
  }, [indexers.data, definitions.data, canListDefinitions]);

  const effectiveSelected = useMemo(
    () => selected ?? new Set(available.map((item) => item.id)),
    [selected, available],
  );
  const selectedIds = useMemo(
    () => available.filter((item) => effectiveSelected.has(item.id)).map((item) => item.id),
    [available, effectiveSelected],
  );
  const allSelected = available.length > 0 && selectedIds.length === available.length;
  const requestIndexerIds: string[] | undefined =
    selectedIds.length === 0 ? [] : allSelected ? undefined : selectedIds;
  const minSeeders = Math.max(0, Math.trunc(Number(minSeedersInput) || 0));

  const searchParams = useQuery(searchQuery({ q, minSeeders, indexerIds: requestIndexerIds }));

  const loading =
    q !== "" &&
    selectedIds.length > 0 &&
    searchParams.fetchStatus === "fetching" &&
    !searchParams.data;

  const results = useMemo(() => searchParams.data?.results ?? [], [searchParams.data]);
  const indexerErrors = searchParams.data?.indexer_errors ?? [];

  const displayed = useMemo(
    () =>
      filterAndSort(
        results,
        {
          minSeeders,
          quality,
          libraryType,
          minSize: optionalFloat(minSize),
          maxSize: optionalFloat(maxSize),
        },
        sortBy,
      ),
    [results, minSeeders, quality, libraryType, minSize, maxSize, sortBy],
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
      void searchParams.refetch();
      return;
    }
    void navigate({ to: "/search", search: { q: trimmed } });
  };

  const searching = searchParams.isFetching;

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
          <Icon name="information-circle" className="h-5 w-5" />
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
                  <Icon name="magnifying-glass" className="h-5 w-5" />
                )}
                <span className="hidden sm:inline">{t.pt("search", "Search")}</span>
              </button>
            </div>
          </form>

          <details className="dropdown dropdown-end">
            <summary className="btn btn-outline gap-2">
              <Icon name="server" className="h-5 w-5" />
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
                        {indexerTypeLabelForSearch(t, item.type)}
                      </span>
                    </label>
                  ))}
                </div>
                {selectedIds.length === 0 && (
                  <div role="alert" className="alert alert-warning mt-2 py-2">
                    <Icon name="exclamation-triangle" className="h-4 w-4" />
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

      {loading && (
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
            <Icon name="magnifying-glass" className="mb-4 h-16 w-16 text-base-content/30" />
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

      {searchParams.isError && (
        <div role="alert" className="alert alert-error mb-6">
          <span>
            {t("Search failed: %{reason}", {
              reason: errorText(searchParams.error, t("Unknown error")),
            })}
          </span>
          <button type="button" className="btn btn-sm" onClick={() => void searchParams.refetch()}>
            {t("Retry")}
          </button>
        </div>
      )}

      {indexerErrors.length > 0 && (
        <div role="alert" className="alert alert-warning mb-6">
          <Icon name="exclamation-triangle" className="h-5 w-5 shrink-0" />
          <div className="min-w-0 flex-1">
            <p className="font-medium">{t("Some indexers failed")}</p>
            <ul className="list-inside list-disc text-sm">
              {indexerErrors.map((failure, index) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: one indexer can report several failures; the list is a read-only snapshot of the search response, so the position is its identity
                <li key={`${failure.indexer}-${index}`}>
                  {failure.indexer}: {failure.error}{" "}
                  <span className="badge badge-xs">{failure.error_type}</span>
                </li>
              ))}
            </ul>
          </div>
          <button type="button" className="btn btn-sm" onClick={() => void searchParams.refetch()}>
            {t("Retry")}
          </button>
        </div>
      )}

      {q !== "" &&
        !loading &&
        selectedIds.length > 0 &&
        !searchParams.isError &&
        searchParams.data !== undefined &&
        displayed.length === 0 && (
          <div className="card bg-base-100 shadow-lg">
            <div className="card-body flex flex-col items-center justify-center py-16">
              <Icon name="exclamation-circle" className="mb-4 h-16 w-16 text-base-content/30" />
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

      {q !== "" && !loading && displayed.length > 0 && (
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
                </tr>
              </thead>
              <tbody id="search-results">
                {displayed.map((result) => (
                  <ResultRow
                    key={`${result.download_url}|${result.indexer}`}
                    result={result}
                    onSelect={() => setDetail(result)}
                  />
                ))}
              </tbody>
            </table>
          </div>
        </div>
      )}

      {detail && <ResultDetailModal result={detail} onClose={() => setDetail(null)} />}
    </div>
  );
}

function ResultRow({ result, onSelect }: { result: IndexerSearchResult; onSelect: () => void }) {
  const t = useT();
  const display = useTimeDisplay();
  const type = detectResultType(result);
  const badges = qualityBadges(result.quality);
  const sources = result.sources && result.sources.length > 0 ? result.sources : null;
  const sourceCount = sources?.length ?? 1;
  const sourceNames = sources?.map((source) => source.indexer).join(", ") ?? result.indexer;
  const isUsenet = result.download_protocol === "nzb";
  const score = healthScore(result);
  const scorePct = Math.trunc(score * 100);
  const infoUrl = infoPageUrl(result.info_url);

  return (
    <tr className="hover">
      <td className="max-w-0">
        <div className="flex min-w-0 flex-col gap-1">
          <button
            type="button"
            className="truncate text-left text-sm font-semibold hover:text-primary"
            title={result.title}
            onClick={onSelect}
          >
            {result.title}
          </button>
          {badges.length > 0 && (
            <div className="flex flex-wrap gap-1">
              {badges.map((badge) => (
                <span key={badge.text} className={`badge badge-xs ${badge.color}`}>
                  {badge.text}
                </span>
              ))}
            </div>
          )}
          <div className="flex flex-wrap gap-1">
            <span
              className={`badge badge-xs ${resultTypeBadgeClass(type.kind)}`}
              title={resultTypeSourceHint(t, type.source)}
            >
              {resultTypeLabel(t, type.kind)}
              {type.source === "title" ? "?" : ""}
            </span>
            {result.category !== null && result.category !== undefined && (
              <span
                className="badge badge-ghost badge-xs"
                title={t("Category: %{category}", { category: result.category })}
              >
                {result.category}
              </span>
            )}
            <span className="badge badge-ghost badge-xs">{result.indexer}</span>
            {sourceCount > 1 && (
              <span className="badge badge-info badge-xs" title={sourceNames}>
                {t.nt("%{count} source", "%{count} sources", sourceCount)}
              </span>
            )}
          </div>
        </div>
      </td>
      <td className="align-top">
        <div className="font-mono text-sm text-base-content/70">{formatSize(result.size)}</div>
      </td>
      <td className="hidden align-top md:table-cell">
        {isUsenet ? (
          <span className="badge badge-info badge-sm">Usenet</span>
        ) : (
          <div className="flex items-center gap-3">
            <span
              className={`badge badge-sm ${healthColorClass(score)}`}
              role="progressbar"
              aria-valuenow={scorePct}
              aria-valuemin={0}
              aria-valuemax={100}
            >
              {scorePct}%
            </span>
            <div className="flex flex-col gap-0.5 text-sm">
              <span className="font-semibold text-success">↑ {result.seeders ?? 0}</span>
              <span className="text-base-content/70">↓ {result.leechers ?? 0}</span>
            </div>
          </div>
        )}
      </td>
      <td className="hidden align-top lg:table-cell">
        <div className="flex flex-col gap-1">
          <div className="flex flex-wrap gap-1">
            {infoUrl ? (
              <a
                href={infoUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="badge badge-outline badge-sm hover:border-primary hover:text-primary"
                title={t("View this release on %{indexer}", { indexer: result.indexer })}
              >
                {result.indexer}
              </a>
            ) : (
              <span className="badge badge-outline badge-sm">{result.indexer}</span>
            )}
          </div>
          {result.published_at && (
            <span className="text-xs text-base-content/60">
              {formatDate(result.published_at, display)}
            </span>
          )}
        </div>
      </td>
    </tr>
  );
}

function ResultDetailModal({
  result,
  onClose,
}: {
  result: IndexerSearchResult;
  onClose: () => void;
}) {
  const t = useT();
  const display = useTimeDisplay();
  const type = detectResultType(result);
  const isUsenet = result.download_protocol === "nzb";
  const score = healthScore(result);
  const scorePct = Math.trunc(score * 100);
  const infoUrl = infoPageUrl(result.info_url);
  const description = qualityDescription(result.quality) ?? t("Unknown");
  const badges = qualityBadges(result.quality);
  const sources =
    result.sources && result.sources.length > 0
      ? result.sources
      : [{ indexer: result.indexer, info_url: result.info_url ?? null }];

  return (
    <Modal id="search-result-detail" title={result.title} onClose={onClose}>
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
                <span
                  className={`badge ${healthColorClass(score)}`}
                  role="progressbar"
                  aria-valuenow={scorePct}
                  aria-valuemin={0}
                  aria-valuemax={100}
                >
                  {scorePct}%
                </span>
              </div>
            </>
          )}
        </div>
        <div className="stat rounded-lg bg-base-200 p-4">
          <div className="stat-title text-xs">{t("Source")}</div>
          <div className="stat-value text-base">
            {infoUrl ? (
              <a
                href={infoUrl}
                target="_blank"
                rel="noopener noreferrer"
                className="badge badge-outline hover:border-primary hover:text-primary"
                title={t("View this release on %{indexer}", { indexer: result.indexer })}
              >
                {result.indexer}
              </a>
            ) : (
              <span className="badge badge-outline">{result.indexer}</span>
            )}
          </div>
        </div>
      </div>

      {!isUsenet && (
        <div className="mb-6 grid grid-cols-2 gap-4">
          <div className="flex items-center gap-3 rounded-lg bg-base-200 p-4">
            <span className="text-3xl text-success">↑</span>
            <div>
              <div className="text-xs text-base-content/70">{t("Seeders")}</div>
              <div className="text-2xl font-bold text-success">{result.seeders ?? 0}</div>
            </div>
          </div>
          <div className="flex items-center gap-3 rounded-lg bg-base-200 p-4">
            <span className="text-3xl text-primary">↓</span>
            <div>
              <div className="text-xs text-base-content/70">{t("Leechers")}</div>
              <div className="text-2xl font-bold text-primary">{result.leechers ?? 0}</div>
            </div>
          </div>
        </div>
      )}

      <div className="mb-6 space-y-3 text-sm">
        <div className="flex items-center gap-2">
          <span className="text-base-content/70">{t("Downloads to:")}</span>
          <span
            className={`badge gap-1 ${resultTypeBadgeClass(type.kind)}`}
            title={resultTypeSourceHint(t, type.source)}
          >
            {resultTypeLabel(t, type.kind)}
          </span>
        </div>
        {result.published_at && (
          <div className="flex items-center gap-2">
            <span className="text-base-content/70">{t("Published:")}</span>
            <span className="font-semibold">{formatDate(result.published_at, display)}</span>
          </div>
        )}
        <div className="flex items-center gap-2">
          <span className="text-base-content/70">{t("Indexer:")}</span>
          <span className="font-semibold">{result.indexer}</span>
        </div>
        {result.category !== null && result.category !== undefined && (
          <div className="flex items-center gap-2">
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

      <div className="modal-action">
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Close")}
        </button>
      </div>
    </Modal>
  );
}
