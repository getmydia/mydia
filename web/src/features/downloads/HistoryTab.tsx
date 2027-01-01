import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import type { TimeDisplay } from "../../app/timeDisplay";
import { cx } from "../../components/AppLink";
import { getLocale, useT } from "../../i18n";
import { RowAction, RowActions } from "./AdminList";
import type { DownloadView } from "./api";
import {
  displayStatus,
  displayTitle,
  episodeDetails,
  formatDisplayDateTime,
  formatDisplayTime,
  formatFileSize,
  formatQuality,
  importedInClient,
  removableFromHistory,
} from "./format";
import { HeroIcon } from "./heroIcons";
import { ClientChip } from "./QueueParts";

type Translate = ReturnType<typeof useT>;

/** Where the torrent of a past import is now. */
function historyState(t: Translate, download: DownloadView): { label: string; badge: string } {
  if (download.imported_seeding) {
    const { label, badgeClass } = displayStatus(t, download);
    return { label, badge: `badge-soft ${badgeClass}` };
  }
  if (importedInClient(download)) {
    return { label: t.pt("download", "In client"), badge: "badge-soft badge-info" };
  }
  // A client that has not answered yet, or that Mydia no longer knows, says nothing.
  return {
    label: download.in_client === false ? t.pt("download", "Finished") : t("Imported"),
    badge: "badge-ghost",
  };
}

function dayOf(at: Date, display: TimeDisplay): string {
  return new Intl.DateTimeFormat("en-CA", { timeZone: display.timeZone }).format(at);
}

function dayLabel(t: Translate, at: Date, now: Date, display: TimeDisplay): string {
  const day = dayOf(at, display);
  const today = dayOf(now, display);
  if (day === today) {
    return t("Today");
  }
  const yesterday = new Date(`${today}T00:00:00Z`);
  yesterday.setUTCDate(yesterday.getUTCDate() - 1);
  if (day === yesterday.toISOString().slice(0, 10)) {
    return t("Yesterday");
  }
  return new Intl.DateTimeFormat(getLocale().replace("_", "-"), {
    timeZone: display.timeZone,
    weekday: "long",
    month: "long",
    day: "numeric",
    year: day.slice(0, 4) === today.slice(0, 4) ? undefined : "numeric",
  }).format(at);
}

/** What can be done with a past import, in its row and in the detail drawer. */
export function HistoryActions({
  download,
  context,
  onDetails,
  onRematch,
  onShowImported,
  onRemove,
}: {
  download: DownloadView;
  context: "history" | "drawer";
  onDetails?: () => void;
  onRematch?: () => void;
  onShowImported: () => void;
  onRemove?: () => void;
}) {
  const t = useT();
  return (
    <RowActions id={`${context}-actions-${download.id}`}>
      {onDetails && (
        <RowAction
          id={`${context}-details-${download.id}`}
          icon="information-circle"
          title={t("Details")}
          onClick={onDetails}
        />
      )}
      {onRematch && (
        <RowAction
          id={`${context}-rematch-${download.id}`}
          icon="arrow-path"
          title={t("Re-match to the correct title")}
          onClick={onRematch}
        />
      )}
      {importedInClient(download) && (
        <RowAction
          id={`${context}-show-${download.id}`}
          icon="arrow-right"
          title={t("Show in Imported")}
          onClick={onShowImported}
        />
      )}
      {onRemove && removableFromHistory(download) && (
        <RowAction
          id={`${context}-remove-${download.id}`}
          icon="x-mark"
          title={t("Remove from history")}
          onClick={onRemove}
        />
      )}
    </RowActions>
  );
}

/** Every past import by day, newest first, also those whose torrent left its client. */
export function HistoryTab({
  entries,
  display,
  clientUrls,
  actions,
  hasMore,
  loadingMore,
  onLoadMore,
}: {
  entries: DownloadView[];
  display: TimeDisplay;
  clientUrls: Record<string, string>;
  actions: (download: DownloadView) => ReactNode;
  hasMore: boolean;
  loadingMore: boolean;
  onLoadMore: () => void;
}) {
  const t = useT();
  const now = new Date();
  const days: { label: string; entries: DownloadView[] }[] = [];
  for (const entry of entries) {
    const label = dayLabel(t, new Date(entry.imported_at ?? entry.updated_at), now, display);
    const last = days.at(-1);
    if (last?.label === label) {
      last.entries.push(entry);
    } else {
      days.push({ label, entries: [entry] });
    }
  }
  return (
    <div id="history-list">
      {days.map((day) => (
        <section key={day.label}>
          <h2 className="pt-3 pb-1 text-xs font-semibold uppercase tracking-wide text-base-content/60">
            {day.label}
          </h2>
          <ul className="list -mx-3 sm:-mx-4">
            {day.entries.map((entry) => (
              <HistoryRow
                key={entry.id}
                entry={entry}
                display={display}
                clientUrl={entry.download_client ? clientUrls[entry.download_client] : undefined}
                actions={actions(entry)}
              />
            ))}
          </ul>
        </section>
      ))}
      {hasMore && (
        <div className="pt-3 text-center">
          <button
            type="button"
            id="history-load-more"
            className="btn btn-sm"
            disabled={loadingMore}
            onClick={onLoadMore}
          >
            {t("Load more")}
          </button>
        </div>
      )}
    </div>
  );
}

function HistoryRow({
  entry,
  display,
  clientUrl,
  actions,
}: {
  entry: DownloadView;
  display: TimeDisplay;
  clientUrl: string | undefined;
  actions: ReactNode;
}) {
  const t = useT();
  const state = historyState(t, entry);
  const episode = episodeDetails(t, entry);
  const quality = formatQuality(((entry.metadata ?? {}) as Record<string, unknown>).quality);
  return (
    <li
      id={`history-${entry.id}`}
      className="list-row items-center gap-3 px-3 sm:px-4 py-2.5 hover:bg-base-300/40 transition-colors"
    >
      <div className="list-col-grow min-w-0">
        <div className="flex items-center gap-2 min-w-0">
          <span
            id={`history-status-${entry.id}`}
            className={cx("badge badge-sm shrink-0", state.badge)}
          >
            {state.label}
          </span>
          {entry.library_item_id ? (
            <Link
              to={`/media/${entry.library_item_id}`}
              className="link link-hover font-medium text-sm truncate min-w-0"
            >
              {displayTitle(entry)}
            </Link>
          ) : (
            <span className="font-medium text-sm truncate min-w-0">{displayTitle(entry)}</span>
          )}
          {episode && (
            <span className="text-xs text-base-content/60 shrink-[4] min-w-0 truncate">
              {episode}
            </span>
          )}
        </div>
        {entry.media_title && (
          <div className="truncate text-xs text-base-content/50 mt-0.5" title={entry.title}>
            {entry.title}
          </div>
        )}
        <div className="flex items-center gap-x-3 gap-y-1 flex-wrap mt-1 text-xs text-base-content/60">
          <span
            className="inline-flex items-center gap-1"
            title={formatDisplayDateTime(entry.imported_at, display)}
          >
            <HeroIcon name="clock" className="size-3 opacity-70" />
            {formatDisplayTime(entry.imported_at ?? "", display)}
          </span>
          {quality && (
            <span className="badge badge-ghost badge-sm whitespace-nowrap">{quality}</span>
          )}
          {entry.size > 0 && (
            <span className="inline-flex items-center gap-1 tabular-nums">
              <HeroIcon name="circle-stack" className="size-3 opacity-70" />
              {formatFileSize(entry.size)}
            </span>
          )}
          {entry.indexer && (
            <span className="inline-flex items-center gap-1" title={t("Indexer")}>
              <HeroIcon name="magnifying-glass" className="size-3 opacity-70" />
              {entry.indexer}
            </span>
          )}
          {entry.download_client && (
            <ClientChip
              id={`history-client-${entry.id}`}
              name={entry.download_client}
              url={clientUrl}
            />
          )}
        </div>
      </div>
      <div className="flex items-center gap-2 shrink-0 max-sm:row-start-2 max-sm:col-span-full max-sm:justify-end max-sm:-mt-2">
        {actions}
      </div>
    </li>
  );
}
