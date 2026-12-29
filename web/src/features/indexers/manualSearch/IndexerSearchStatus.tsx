import type { components } from "../../../api/schema";
import { useT } from "../../../i18n";
import { serverText } from "../../../i18n/serverMessages";
import { HeroIcon } from "../../library/HeroIcon";
import type { ManualIndexerProgress } from "../api";
import { engineName, pausedList, type Translate } from "../presentation";

export type Cardigann = components["schemas"]["CardigannHealth"];

function statusLabel(t: Translate, row: ManualIndexerProgress): string {
  switch (row.status) {
    case "pending":
      return t("searching...");
    case "ok":
      return t.nt(
        "%{count} result · %{duration}ms",
        "%{count} results · %{duration}ms",
        row.result_count,
        { duration: row.duration_ms },
      );
    case "timeout":
      return t("timed out");
    case "error":
      return row.error ? serverText(row.error) : t("failed");
  }
}

function StatusIcon({ status }: { status: ManualIndexerProgress["status"] }) {
  switch (status) {
    case "pending":
      return <span className="loading loading-spinner loading-xs" />;
    case "ok":
      return <HeroIcon name="check-circle" className="h-4 w-4 shrink-0 text-success" />;
    case "error":
      return <HeroIcon name="exclamation-triangle" className="h-4 w-4 shrink-0 text-error" />;
    case "timeout":
      return <HeroIcon name="clock" className="h-4 w-4 shrink-0 text-warning" />;
  }
}

/**
 * `IndexerComponents.indexer_search_status/1`: the search's progress in one line,
 * unfolding to a row per indexer. `onRetry` searches one indexer again, first
 * asking Prowlarr to retest what it paused when `retestPaused` is set.
 */
export function IndexerSearchStatus({
  indexers,
  cardigann,
  onRetry,
}: {
  indexers: ManualIndexerProgress[];
  cardigann: Cardigann | null;
  onRetry?: (indexerId: string, retestPaused: boolean) => void;
}) {
  const t = useT();
  if (indexers.length === 0) {
    return null;
  }
  const now = Date.now();
  // Sorted by name, so rows keep their place as indexers settle out of order.
  const rows = [...indexers]
    .sort((a, b) => a.indexer.localeCompare(b.indexer))
    .map((row) => ({
      ...row,
      paused: row.paused.filter((pause) => Date.parse(pause.disabled_till) > now),
    }));
  const results = rows.reduce((sum, row) => sum + (row.status === "ok" ? row.result_count : 0), 0);
  const total = rows.length;
  const done = rows.filter((row) => row.status !== "pending").length;
  const failed = rows.filter((row) => row.status === "error" || row.status === "timeout").length;
  const paused = rows.reduce((sum, row) => sum + row.paused.length, 0);
  const searching = done < total;
  return (
    <div id="indexer-search-status" className="mb-4" aria-busy={searching}>
      <details className="collapse collapse-arrow border border-base-300 bg-base-200/50">
        <summary className="collapse-title flex flex-wrap items-center gap-x-2 gap-y-1 text-sm font-medium">
          {searching ? (
            <>
              <span
                className="loading loading-spinner loading-xs shrink-0 text-primary"
                aria-hidden="true"
              />
              <span className="sr-only">{t("Searching indexers")}</span>
            </>
          ) : (
            <HeroIcon name="check-circle" className="h-4 w-4 shrink-0 text-success" />
          )}
          <span>
            {t.nt(
              "%{count} result · %{done}/%{total} indexers",
              "%{count} results · %{done}/%{total} indexers",
              results,
              { done, total },
            )}
          </span>
          {cardigann && cardigann.installed > 0 && (
            <span id="indexer-search-cardigann" className="badge badge-ghost badge-sm">
              {t("Cardigann: %{engine} · %{enabled}/%{installed}", {
                engine: engineName(t, cardigann.engine),
                enabled: cardigann.enabled,
                installed: cardigann.installed,
              })}
            </span>
          )}
          {failed > 0 && (
            <span className="badge badge-error badge-sm">
              {t.nt("%{count} failed", "%{count} failed", failed)}
            </span>
          )}
          {paused > 0 && (
            <span id="indexer-search-paused-count" className="badge badge-sm badge-warning">
              {t.nt("%{count} paused", "%{count} paused", paused)}
            </span>
          )}
          {searching && (
            <progress className="progress progress-primary h-1 w-full" value={done} max={total} />
          )}
        </summary>
        <div className="collapse-content">
          <ul className="w-full divide-y divide-base-300 text-sm">
            {rows.map((row) => (
              <li
                key={row.indexer_id}
                id={`indexer-status-${row.indexer_id}`}
                className="flex flex-wrap items-center gap-x-2 gap-y-1 py-2"
              >
                <StatusIcon status={row.status} />
                <span className="min-w-0 flex-1 truncate font-medium">{row.indexer}</span>
                <span className="min-w-0 break-words text-right text-xs opacity-70">
                  {statusLabel(t, row)}
                </span>
                {onRetry && (row.status === "error" || row.status === "timeout") && (
                  <button
                    type="button"
                    className="btn btn-ghost btn-xs"
                    onClick={() => onRetry(row.indexer_id, false)}
                  >
                    {t("Retry")}
                  </button>
                )}
                {row.paused.length > 0 && (
                  <div
                    id={`indexer-paused-${row.indexer_id}`}
                    className="flex basis-full flex-wrap items-center gap-2 pl-6 text-xs text-warning"
                  >
                    <HeroIcon name="pause-circle" className="h-4 w-4 shrink-0" />
                    <span>
                      {t("Skipped by Prowlarr (paused after failures): %{indexers}", {
                        indexers: pausedList(t, row.paused, now),
                      })}
                    </span>
                    {onRetry && (
                      <button
                        type="button"
                        id={`indexer-retest-paused-${row.indexer_id}`}
                        className="btn btn-ghost btn-xs"
                        onClick={() => onRetry(row.indexer_id, true)}
                      >
                        {t("Retest & search again")}
                      </button>
                    )}
                  </div>
                )}
              </li>
            ))}
          </ul>
        </div>
      </details>
    </div>
  );
}
