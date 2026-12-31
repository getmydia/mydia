import { Link } from "@tanstack/react-router";
import { type CSSProperties, type ReactNode, useEffect, useRef, useState } from "react";
import type { TimeDisplay } from "../../app/timeDisplay";
import { cx } from "../../components/AppLink";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { RowAction, RowActions } from "./AdminList";
import { AdminLink } from "./AdminPage";
import type { DownloadView, SeedingGoal } from "./api";
import {
  displayStatus,
  displayTitle,
  episodeDetails,
  formatEta,
  formatFileSize,
  formatNextRetry,
  formatProgress,
  formatProtocol,
  formatQuality,
  formatRatio,
  formatRelativeTime,
  formatSpeed,
  importIssue,
  importIssueLabel,
  isRemoving,
  type leftoverSummaryOf,
  progressValue,
  rowStatusDotClass,
  softStalled,
  stallNotice,
  statusLabel,
  type summaryOf,
  torrentStatusLabel,
} from "./format";
import { HeroIcon } from "./heroIcons";
import {
  type DownloadIssue,
  ISSUE_KINDS,
  type Issue,
  type IssueKind,
  issueKindLabel,
  slugify,
  type TorrentIssue,
} from "./issues";
import { LibrarySearchForm } from "./LibrarySearchForm";
import { type QueueSearch, type QueueTab, queuePath, type StatusKey } from "./queueSearch";
import { chipText, chipTitle } from "./seedingGoal";

const anchor = (name: string) => ({ anchorName: name }) as CSSProperties;
const anchored = (name: string) => ({ positionAnchor: name }) as CSSProperties;

/** Closes the popover `list` before running a menu item's action. */
const closing = (list: string, action: () => void) => () => {
  (
    document.getElementById(list) as (HTMLElement & { hidePopover?: () => void }) | null
  )?.hidePopover?.();
  action();
};

/** `ListComponents.empty_state/1`. */
export function EmptyState({
  icon,
  title,
  description,
  action,
}: {
  icon: string;
  title: string;
  description: string;
  action?: ReactNode;
}) {
  return (
    <div
      id="downloads-empty-state"
      className="flex flex-col items-center justify-center py-16 text-center"
    >
      <HeroIcon name={icon} className="size-16 text-base-content/30 mb-4" />
      <h3 className="text-xl font-semibold text-base-content/70 mb-2">{title}</h3>
      <p className="text-base-content/50">{description}</p>
      {action && <div className="mt-4">{action}</div>}
    </div>
  );
}

/** `ListComponents.client_chip/1`: a badge, linking to the client's web UI when it has one. */
export function ClientChip({ id, name, url }: { id: string; name: string; url?: string | null }) {
  const t = useT();
  if (url) {
    return (
      <span className="tooltip max-w-full min-w-0" data-tip={t("Open %{name}", { name })}>
        <a
          id={id}
          href={url}
          target="_blank"
          rel="noopener noreferrer"
          className="badge badge-ghost badge-sm gap-1 max-w-full hover:badge-outline transition-colors"
        >
          <HeroIcon name="server" className="size-3 shrink-0 opacity-70" />
          <span className="truncate min-w-0">{name}</span>
          <HeroIcon name="arrow-top-right-on-square" className="size-3 shrink-0 opacity-70" />
        </a>
      </span>
    );
  }
  return (
    <span id={id} className="badge badge-ghost badge-sm gap-1 max-w-full" title={name}>
      <HeroIcon name="server" className="size-3 shrink-0 opacity-70" />
      <span className="truncate min-w-0">{name}</span>
    </span>
  );
}

/** `ListComponents.client_shortcut/1`. */
export function ClientShortcut({ urls }: { urls: Record<string, string> }) {
  const t = useT();
  const names = Object.keys(urls).sort();
  if (names.length === 0) {
    return null;
  }
  if (names.length === 1) {
    const name = names[0] as string;
    const label = t("Open %{name}", { name });
    return (
      <a
        id="downloads-open-client"
        href={urls[name]}
        target="_blank"
        rel="noopener noreferrer"
        className="btn btn-sm btn-ghost"
        title={label}
        aria-label={label}
      >
        <HeroIcon name="arrow-top-right-on-square" className="w-4 h-4" />
        <span className="hidden sm:inline ml-1">{label}</span>
      </a>
    );
  }
  return (
    <div className="dropdown dropdown-end z-20">
      <button
        id="downloads-open-client"
        type="button"
        tabIndex={0}
        className="btn btn-sm btn-ghost"
        aria-label={t("Open download client")}
      >
        <HeroIcon name="arrow-top-right-on-square" className="w-4 h-4" />
        <span className="hidden sm:inline ml-1">{t("Open client")}</span>
      </button>
      <ul
        // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors Elixir markup (UI parity)
        tabIndex={0}
        className="dropdown-content menu bg-base-100 rounded-box shadow-lg border border-base-300 w-52 p-2"
      >
        {names.map((name) => (
          <li key={name}>
            <a
              id={`downloads-open-client-${slugify(name)}`}
              href={urls[name]}
              target="_blank"
              rel="noopener noreferrer"
              onClick={() => (document.activeElement as HTMLElement | null)?.blur()}
            >
              {name}
            </a>
          </li>
        ))}
      </ul>
    </div>
  );
}

/**
 * `ListComponents.stats_bar/1`, and what imported downloads still take up in
 * their clients (not in Elixir), which links to the list of them.
 */
export function StatsBar({
  summary,
  leftover,
  leftoverHref,
}: {
  summary: ReturnType<typeof summaryOf>;
  leftover: ReturnType<typeof leftoverSummaryOf>;
  leftoverHref: string;
}) {
  const t = useT();
  if (summary.active <= 0 && leftover.count <= 0) {
    return null;
  }
  return (
    <div
      id="downloads-stats"
      className="stats stats-vertical sm:stats-horizontal w-full bg-base-100 shadow mb-4"
    >
      {summary.active > 0 && (
        <>
          <div className="stat py-3">
            <div className="stat-figure text-primary">
              <HeroIcon name="arrow-down-tray" className="size-6" />
            </div>
            <div className="stat-title">{t.pt("download", "Active")}</div>
            <div className="stat-value text-2xl tabular-nums">{summary.active}</div>
            {summary.stalled > 0 ? (
              <div id="downloads-stats-stalled" className="stat-desc text-warning">
                {t.nt("%{count} stalled", "%{count} stalled", summary.stalled, {
                  count: summary.stalled,
                })}
              </div>
            ) : (
              <div className="stat-desc">{t("in the queue")}</div>
            )}
          </div>
          <div className="stat py-3">
            <div className="stat-figure text-info">
              <HeroIcon name="arrow-down" className="size-6" />
            </div>
            <div className="stat-title">{t.pt("download speed", "Download")}</div>
            <div className="stat-value text-2xl tabular-nums">
              {formatSpeed(summary.downloadSpeed)}
            </div>
          </div>
          <div className="stat py-3">
            <div className="stat-figure text-success">
              <HeroIcon name="arrow-up" className="size-6" />
            </div>
            <div className="stat-title">{t.pt("upload speed", "Upload")}</div>
            <div className="stat-value text-2xl tabular-nums">
              {formatSpeed(summary.uploadSpeed)}
            </div>
          </div>
          <div className="stat py-3">
            <div className="stat-figure text-secondary">
              <HeroIcon name="circle-stack" className="size-6" />
            </div>
            <div className="stat-title">{t("Remaining")}</div>
            <div className="stat-value text-2xl tabular-nums">
              {formatFileSize(summary.remainingBytes)}
            </div>
            <div className="stat-desc">
              {summary.etaSeconds !== null
                ? t("done in %{eta}", { eta: formatEta(t, summary.etaSeconds) })
                : t("no estimate")}
            </div>
          </div>
        </>
      )}
      {leftover.count > 0 && (
        <AdminLink
          id="downloads-stats-in-client"
          to={leftoverHref}
          current={false}
          className="stat py-3 hover:bg-base-200 transition-colors"
        >
          <div className="stat-figure text-warning">
            <HeroIcon name="inbox-stack" className="size-6" />
          </div>
          <div className="stat-title">{t("Imported, still in client")}</div>
          <div className="stat-value text-2xl tabular-nums">{leftover.count}</div>
          <div className="stat-desc">
            {t.nt("%{size}, %{count} seeding", "%{size}, %{count} seeding", leftover.seeding, {
              size: formatFileSize(leftover.bytes),
              count: leftover.seeding,
            })}
          </div>
        </AdminLink>
      )}
    </div>
  );
}

type TabSpec = {
  key: QueueTab;
  label: string;
  icon: string;
  count: number;
  tone?: "error";
  dot?: boolean;
};

/** `ListComponents.tab_bar/1`: `tabs-lift` links with the page body in the panel after the active one. */
export function TabBar({
  state,
  tabs,
  children,
}: {
  state: QueueSearch;
  tabs: TabSpec[];
  children: ReactNode;
}) {
  const t = useT();
  return (
    <div id="downloads-tabs" className="tabs tabs-lift">
      {tabs.map((tab) => (
        <TabEntry key={tab.key} state={state} tab={tab} label={t("Some downloads are stalled")}>
          {tab.key === state.tab ? children : null}
        </TabEntry>
      ))}
    </div>
  );
}

function TabEntry({
  state,
  tab,
  label,
  children,
}: {
  state: QueueSearch;
  tab: TabSpec;
  label: string;
  children: ReactNode;
}) {
  const href = queuePath(state, {
    tab: tab.key,
    view: "active",
    status: null,
    kind: null,
    download: null,
  });
  return (
    <>
      <AdminLink
        id={`downloads-tab-${tab.key}`}
        to={href}
        current={tab.key === state.tab}
        className="tab gap-1.5"
      >
        <HeroIcon name={tab.icon} className="size-4" />
        {tab.label}
        {tab.count > 0 && (
          <span
            id={`downloads-tab-${tab.key}-count`}
            className={["badge badge-sm tabular-nums", tab.tone === "error" && "badge-error"]
              .filter(Boolean)
              .join(" ")}
          >
            {tab.count}
          </span>
        )}
        {tab.dot && (
          <span
            id={`downloads-tab-${tab.key}-stalled`}
            className="status status-warning"
            role="img"
            aria-label={label}
          />
        )}
      </AdminLink>
      {tab.key === state.tab && (
        <div
          id="downloads-tab-panel"
          className="tab-content bg-base-100 border-base-300 p-3 sm:p-4"
        >
          {children}
        </div>
      )}
    </>
  );
}

/** `ListComponents.filter_bar/1`: search, client select, status chips and the Issues kind chips. */
export function FilterBar({
  state,
  clients,
  statuses,
  issueCounts,
  onChange,
}: {
  state: QueueSearch;
  clients: string[];
  statuses: readonly StatusKey[];
  issueCounts: Record<IssueKind, number> | null;
  onChange: (changes: Partial<QueueSearch>) => void;
}) {
  const t = useT();
  const [q, setQ] = useState(state.q ?? "");
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  useEffect(() => setQ(state.q ?? ""), [state.q]);
  useEffect(() => () => void (timer.current && clearTimeout(timer.current)), []);

  // `/` focuses the search box, as the Elixir `.FocusSearch` hook does.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "/" || event.metaKey || event.ctrlKey || event.altKey) {
        return;
      }
      if ((event.target as Element | null)?.closest("input, textarea, select, [contenteditable]")) {
        return;
      }
      event.preventDefault();
      searchRef.current?.focus();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const search = (value: string) => {
    setQ(value);
    if (timer.current) {
      clearTimeout(timer.current);
    }
    timer.current = setTimeout(
      () => onChange({ q: value.trim() === "" ? null : value.trim() }),
      300,
    );
  };

  return (
    <form
      id="downloads-filter-form"
      className="flex flex-wrap items-center gap-2"
      onSubmit={(event) => {
        event.preventDefault();
        if (timer.current) {
          clearTimeout(timer.current);
        }
        onChange({ q: q.trim() === "" ? null : q.trim() });
      }}
    >
      <label className="input input-sm w-full sm:w-72">
        <HeroIcon name="magnifying-glass" className="size-4 opacity-50" />
        <input
          ref={searchRef}
          id="downloads-search"
          type="search"
          name="q"
          value={q}
          onChange={(event) => search(event.target.value)}
          placeholder={t("Search downloads")}
          aria-label={t("Search downloads")}
          autoComplete="off"
          className="grow"
        />
        <kbd className="kbd kbd-sm hidden sm:inline-flex">/</kbd>
      </label>

      {clients.length > 1 && (
        <select
          id="downloads-client-filter"
          name="client"
          className="select select-sm w-full sm:w-auto"
          aria-label={t("Download client")}
          value={state.client ?? ""}
          onChange={(event) =>
            onChange({ client: event.target.value === "" ? null : event.target.value })
          }
        >
          <option value="">{t("All clients")}</option>
          {clients.map((client) => (
            <option key={client} value={client}>
              {client}
            </option>
          ))}
        </select>
      )}

      {statuses.length > 0 && (
        <div id="downloads-status-filter" className="filter">
          <input
            className="btn btn-sm filter-reset"
            type="radio"
            name="status"
            value=""
            aria-label={t("All")}
            checked={state.status == null}
            onChange={() => onChange({ status: null })}
          />
          {statuses.map((status) => (
            <input
              key={status}
              id={`downloads-status-${status}`}
              className="btn btn-sm"
              type="radio"
              name="status"
              value={status}
              aria-label={statusLabel(t, status)}
              checked={state.status === status}
              onChange={() => onChange({ status })}
            />
          ))}
        </div>
      )}

      {issueCounts && (
        <div id="issues-kind-filter" className="filter flex-wrap">
          <input
            className="btn btn-sm filter-reset"
            type="radio"
            name="kind"
            value=""
            aria-label={t("All")}
            checked={state.kind == null}
            onChange={() => onChange({ kind: null })}
          />
          {ISSUE_KINDS.filter((kind) => (issueCounts[kind] ?? 0) > 0 || state.kind === kind).map(
            (kind) => (
              <input
                key={kind}
                id={`issues-kind-${kind}`}
                className="btn btn-sm"
                type="radio"
                name="kind"
                value={kind}
                aria-label={`${issueKindLabel(t, kind)} ${issueCounts[kind] ?? 0}`}
                checked={state.kind === kind}
                onChange={() => onChange({ kind })}
              />
            ),
          )}
        </div>
      )}
    </form>
  );
}

/** `ListComponents.active_filters/1`. */
export function ActiveFilters({
  chips,
  onRemove,
  onClear,
}: {
  chips: { key: string; label: string }[];
  onRemove: (key: string) => void;
  onClear: () => void;
}) {
  const t = useT();
  if (chips.length === 0) {
    return null;
  }
  return (
    <div id="downloads-active-filters" className="flex flex-wrap items-center gap-2 mb-3">
      {chips.map((chip) => (
        <span
          key={chip.key}
          id={`downloads-filter-chip-${chip.key}`}
          className="badge badge-outline badge-sm gap-1"
        >
          {chip.label}
          <button
            type="button"
            className="btn btn-ghost btn-circle btn-xs size-4 -me-1 opacity-60 hover:opacity-100"
            aria-label={t("Remove filter %{filter}", { filter: chip.label })}
            onClick={() => onRemove(chip.key)}
          >
            <HeroIcon name="x-mark" className="size-3" />
          </button>
        </span>
      ))}
      <button
        type="button"
        id="downloads-clear-filters"
        className="btn btn-link btn-xs"
        onClick={onClear}
      >
        {t.pt("filters", "Clear filters")}
      </button>
    </div>
  );
}

/** `ListComponents.download_actions/1`: the icon strip of one in-flight or imported download, on its row or in the detail drawer. */
export function DownloadActions({
  download,
  context,
  onDetails,
  onPause,
  onResume,
  onCancel,
  onClear,
  onRematch,
  onChangeMatch,
}: {
  download: DownloadView;
  context: "row" | "drawer";
  /** Only a row has a Details action. */
  onDetails?: () => void;
  onPause: () => void;
  onResume: () => void;
  onCancel: () => void;
  onClear: () => void;
  onRematch?: () => void;
  onChangeMatch?: () => void;
}) {
  const t = useT();
  const queue = download.imported_at == null;
  const seeding = download.imported_seeding;
  const menu = `${context}-menu-list-${download.id}`;
  return (
    <div
      id={`${context}-actions-${download.id}`}
      className={cx(
        "flex items-center gap-2 shrink-0",
        context === "row" &&
          "max-sm:row-start-2 max-sm:col-span-full max-sm:justify-end max-sm:-mt-2",
      )}
    >
      <RowActions id={`${context}-action-strip-${download.id}`}>
        {onDetails && (
          <RowAction
            id={`download-details-${download.id}`}
            icon="information-circle"
            title={t("Details")}
            onClick={onDetails}
          />
        )}
        {queue ? (
          <>
            {download.status === "paused" ? (
              <RowAction
                id={`${context}-resume-${download.id}`}
                icon="play"
                title={t("Resume download")}
                onClick={onResume}
              />
            ) : (
              <RowAction
                id={`${context}-pause-${download.id}`}
                icon="pause"
                title={t("Pause download")}
                onClick={onPause}
              />
            )}
            <RowAction
              id={`${context}-cancel-${download.id}`}
              icon="x-mark"
              title={t("Cancel download")}
              destructive
              onClick={onCancel}
            />
          </>
        ) : (
          <>
            {seeding?.paused && (
              <RowAction
                id={`${context}-resume-${download.id}`}
                icon="play"
                title={t("Resume seeding")}
                onClick={onResume}
              />
            )}
            {seeding && !seeding.paused && seeding.can_pause && (
              <RowAction
                id={`${context}-pause-${download.id}`}
                icon="pause"
                title={t("Pause seeding")}
                onClick={onPause}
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
            <RowAction
              id={`${context}-clear-${download.id}`}
              icon="trash"
              title={t("Clear completed download")}
              destructive
              onClick={onClear}
            />
          </>
        )}
      </RowActions>
      {queue && onChangeMatch && (
        <>
          <button
            id={`${context}-menu-${download.id}`}
            type="button"
            className="btn btn-sm btn-ghost btn-square"
            popoverTarget={menu}
            style={anchor(`--${context}-menu-${download.id}`)}
            aria-label={t("More actions")}
          >
            <HeroIcon name="ellipsis-vertical" className="size-4" />
          </button>
          <ul
            id={menu}
            popover="auto"
            className="dropdown dropdown-end menu w-48 rounded-box bg-base-200 p-2 shadow"
            style={anchored(`--${context}-menu-${download.id}`)}
          >
            <li>
              <button
                type="button"
                id={`${context}-change-match-${download.id}`}
                onClick={closing(menu, onChangeMatch)}
              >
                <HeroIcon name="pencil-square" className="size-4" /> {t("Change match")}
              </button>
            </li>
          </ul>
        </>
      )}
    </div>
  );
}

function SelectBox({
  selectionMode,
  checked,
  onToggle,
}: {
  selectionMode: boolean;
  checked: boolean;
  onToggle: () => void;
}) {
  return (
    <div
      className={[
        "transition-all",
        selectionMode ? "w-auto opacity-100" : "w-0 opacity-0 overflow-hidden",
      ].join(" ")}
    >
      <input
        type="checkbox"
        className="checkbox checkbox-primary checkbox-sm"
        checked={checked}
        onChange={onToggle}
        disabled={!selectionMode}
      />
    </div>
  );
}

/** One row of the Downloads list (`index.html.heex`'s `#downloads-list`). */
export function DownloadRow({
  download,
  clientUrl,
  display,
  selectionMode,
  selected,
  onToggleSelect,
  onOpen,
  actions,
  onRejectStalled,
  onKeepWaiting,
}: {
  download: DownloadView;
  clientUrl: string | undefined;
  display: TimeDisplay;
  selectionMode: boolean;
  selected: boolean;
  onToggleSelect: () => void;
  onOpen: () => void;
  actions: ReactNode;
  onRejectStalled: () => void;
  onKeepWaiting: () => void;
}) {
  const t = useT();
  const issue = importIssue(download);
  const importError = serverText(download.import_last_error ?? "");
  const removing = isRemoving(download);
  const queue = download.imported_at == null;
  const badge = displayStatus(t, download);
  const dotLabel = issue ? importIssueLabel(t, issue) : badge.label;
  const title = displayTitle(download);
  const details = episodeDetails(t, download);
  const metadata = (download.metadata ?? {}) as Record<string, unknown>;
  const quality = formatQuality(metadata.quality);
  const protocol = formatProtocol(metadata.download_protocol);
  const seeders = metadata.seeders;
  const adopted = metadata.matched_from_client === true;
  const indeterminate = ["queued", "checking"].includes(download.status);
  const stalled = softStalled(download);
  const progressDone = download.progress;

  return (
    <li
      id={`download-${download.id}`}
      className={[
        "list-row items-center gap-3 py-2.5 hover:bg-base-300/40 transition-colors",
        removing && "opacity-60",
      ]
        .filter(Boolean)
        .join(" ")}
    >
      <SelectBox selectionMode={selectionMode} checked={selected} onToggle={onToggleSelect} />
      <div className="list-col-grow min-w-0">
        <div className="flex items-center gap-2 min-w-0">
          {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
          <span
            className={`status status-md shrink-0 ${rowStatusDotClass(download)}`}
            title={dotLabel}
            aria-label={dotLabel}
          />
          {download.library_item_id ? (
            <Link
              to={`/media/${download.library_item_id}`}
              id={`download-title-link-${download.id}`}
              className="link link-hover font-medium text-sm truncate min-w-0"
            >
              {title}
            </Link>
          ) : (
            <span className="font-medium text-sm truncate min-w-0">{title}</span>
          )}
          {details &&
            (download.library_item_id ? (
              <Link
                to={`/media/${download.library_item_id}`}
                className="link link-hover text-xs text-base-content/50 shrink-[4] min-w-0 truncate"
              >
                {details}
              </Link>
            ) : (
              <span className="text-xs text-base-content/50 shrink-[4] min-w-0 truncate">
                {details}
              </span>
            ))}
          {adopted && (
            <span
              className="badge badge-ghost badge-xs shrink-0"
              data-test="adopted-badge"
              title={t(
                "Mydia did not add this torrent. It was already in the download client and matched to your library.",
              )}
            >
              {t("Added outside Mydia")}
            </span>
          )}
          {removing && (
            <span
              id={`removing-${download.id}`}
              className="badge badge-ghost badge-xs shrink-0 gap-1"
            >
              <span className="loading loading-spinner loading-xs" /> {t("Removing…")}
            </span>
          )}
        </div>
        {title !== download.title && (
          <div className="tooltip tooltip-bottom max-w-full block" data-tip={download.title}>
            <button
              type="button"
              className="block max-w-full truncate text-left text-xs text-base-content/40 hover:text-base-content/70 cursor-pointer transition-colors"
              onClick={onOpen}
            >
              {download.title}
            </button>
          </div>
        )}
        {issue && (
          <div className="text-xs text-error flex flex-wrap items-center gap-1.5 mt-0.5">
            <HeroIcon name="exclamation-triangle" className="size-3 shrink-0" />
            <span className="tooltip tooltip-bottom min-w-0" data-tip={importError || undefined}>
              <span className="truncate block">
                {importIssueLabel(t, issue)}: {importError}
              </span>
            </span>
            {(download.import_retry_count ?? 0) > 0 && (
              <>
                <span>•</span>
                <span className="shrink-0">
                  {t("Attempt #%{count}", { count: download.import_retry_count ?? 0 })}
                </span>
              </>
            )}
            {download.import_next_retry_at && (
              <>
                <span>•</span>
                <span className="shrink-0">
                  {t("Next retry: %{time}", {
                    time: formatNextRetry(t, download.import_next_retry_at),
                  })}
                </span>
              </>
            )}
          </div>
        )}
        {download.removal_error && (
          <div
            id={`removal-error-${download.id}`}
            className="text-xs text-error flex items-center gap-1.5 mt-0.5"
          >
            <HeroIcon name="exclamation-triangle" className="size-3 shrink-0" />
            <span className="truncate">
              {t("Couldn't remove from %{client}: %{error}", {
                client: download.download_client ?? "",
                error: download.removal_error,
              })}
            </span>
          </div>
        )}
        {stalled && !removing && (
          <div className="text-xs text-warning flex flex-wrap items-center gap-1.5 mt-0.5">
            <div className="flex items-start gap-1.5 basis-full">
              <HeroIcon name="clock" className="size-3 shrink-0 mt-0.5" />
              <span id={download.auto_reject_capped ? `stall-capped-${download.id}` : undefined}>
                {stallNotice(t, download)}
              </span>
            </div>
            <button
              type="button"
              id={`stall-reject-${download.id}`}
              className="btn btn-xs btn-warning btn-outline shrink-0"
              onClick={onRejectStalled}
            >
              {t("Remove and find another")}
            </button>
            <button
              type="button"
              id={`stall-keep-waiting-${download.id}`}
              className="btn btn-xs btn-ghost shrink-0"
              onClick={onKeepWaiting}
            >
              {t("Keep waiting")}
            </button>
          </div>
        )}
        <div className="flex items-center gap-x-3 gap-y-1 flex-wrap mt-1 text-xs text-base-content/60">
          {quality && (
            <span className="badge badge-ghost badge-sm whitespace-nowrap">{quality}</span>
          )}
          {protocol && <span className="badge badge-ghost badge-sm">{protocol}</span>}
          {queue ? (
            <>
              <span className="inline-flex items-center gap-1" title={t("Download speed")}>
                <HeroIcon name="arrow-down-tray" className="size-3 opacity-70" />
                {formatSpeed(download.download_speed)}
              </span>
              <span
                id={`download-upload-${download.id}`}
                className="inline-flex items-center gap-1"
                title={t("Upload speed")}
              >
                <HeroIcon name="arrow-up-tray" className="size-3 opacity-70" />
                {formatSpeed(download.upload_speed)}
              </span>
              <UploadedMetric download={download} />
              <span className="inline-flex items-center gap-1 tabular-nums" title={t("Size")}>
                <HeroIcon name="circle-stack" className="size-3 opacity-70" />
                {formatFileSize(download.size)}
              </span>
              <span className="inline-flex items-center gap-1" title={t("Time remaining")}>
                <HeroIcon name="clock" className="size-3 opacity-70" />
                {formatEta(t, download.eta)}
              </span>
              {seeders != null && seeders !== "" && (
                <span className="inline-flex items-center gap-1" title={t("Seeders")}>
                  <HeroIcon name="users" className="size-3 opacity-70" />
                  {String(seeders)}
                </span>
              )}
            </>
          ) : (
            <>
              {download.imported_seeding && (
                <span
                  id={`download-status-${download.id}`}
                  className={`badge badge-sm badge-soft whitespace-nowrap ${badge.badgeClass}`}
                >
                  {badge.label}
                </span>
              )}
              <span
                id={`download-upload-${download.id}`}
                className="inline-flex items-center gap-1"
                title={t("Upload speed")}
              >
                <HeroIcon name="arrow-up-tray" className="size-3 opacity-70" />
                {formatSpeed(download.upload_speed)}
              </span>
              <UploadedMetric download={download} />
              <span className="inline-flex items-center gap-1" title={t("Share ratio")}>
                <HeroIcon name="scale" className="size-3 opacity-70" />
                {formatRatio(download.ratio)}
              </span>
              <span className="inline-flex items-center gap-1 tabular-nums" title={t("Size")}>
                <HeroIcon name="circle-stack" className="size-3 opacity-70" />
                {formatFileSize(download.size)}
              </span>
              {download.imported_at && (
                <span
                  className="inline-flex items-center gap-1 text-success/80"
                  title={t.pt("download", "Imported")}
                >
                  <HeroIcon name="check-circle" className="size-3" />
                  {formatRelativeTime(t, download.imported_at, display)}
                </span>
              )}
            </>
          )}
          {download.seeding_goal && (
            <SeedingChip id={`download-seeding-${download.id}`} goal={download.seeding_goal} />
          )}
          {download.download_client && (
            <ClientChip
              id={`download-client-${download.id}`}
              name={download.download_client}
              url={clientUrl}
            />
          )}
        </div>
        {queue && (
          <div className="flex items-center gap-2 mt-1.5">
            {indeterminate ? (
              <>
                <progress className="progress h-1.5 flex-1" />
                <span className="text-xs text-base-content/60 shrink-0 whitespace-nowrap w-16 text-right">
                  {badge.label}
                </span>
              </>
            ) : (
              <>
                <progress
                  className={`progress h-1.5 flex-1 ${stalled ? "progress-warning" : "progress-primary"}`}
                  value={progressValue(progressDone)}
                  max={100}
                />
                <span className="text-xs tabular-nums text-base-content/70 shrink-0 whitespace-nowrap w-12 text-right">
                  {formatProgress(progressDone)}%
                </span>
              </>
            )}
          </div>
        )}
      </div>
      {!removing && actions}
    </li>
  );
}

/** `SeedingComponents.seeding_chip/1`. */
function SeedingChip({ id, goal }: { id: string; goal: SeedingGoal }) {
  const t = useT();
  return (
    <span
      id={id}
      className={`badge badge-sm gap-1 whitespace-nowrap tabular-nums badge-soft ${goal.met ? "badge-success" : "badge-warning"}`}
      title={chipTitle(t, goal)}
    >
      <HeroIcon name={goal.met ? "check-badge" : "arrow-up-circle"} className="size-3" />
      {chipText(t, goal)}
    </span>
  );
}

function UploadedMetric({ download }: { download: DownloadView }) {
  const t = useT();
  if (!download.in_client) {
    return null;
  }
  return (
    <span
      id={`download-uploaded-${download.id}`}
      className="inline-flex items-center gap-1 tabular-nums"
      title={t("Uploaded")}
    >
      <HeroIcon name="arrow-up-circle" className="size-3 opacity-70" />
      {formatFileSize(download.uploaded)}
    </span>
  );
}

const waitsForMatch = (kind: IssueKind) => kind === "needs_matching" || kind === "unresolved";
const statusClass = (kind: IssueKind) =>
  waitsForMatch(kind) ? "status-warning" : kind === "missing" ? "status-neutral" : "status-error";
const reasonClass = (kind: IssueKind) =>
  waitsForMatch(kind) ? "text-warning" : kind === "missing" ? "text-base-content/60" : "text-error";

/** `IssueComponents.issue_row/1`. */
export function IssueRow({
  issue,
  clientUrl,
  selectionMode,
  selected,
  onToggleSelect,
  onOpen,
  onMatchFiles,
  onRetryImport,
  onRetryDownload,
  onRetryRemoval,
  onApplyMapping,
  applyingMapping,
  onDismiss,
  canEdit,
  searchOpen,
  matching,
  onToggleSearch,
  onMatch,
  onRemoveTorrent,
}: {
  issue: Issue;
  clientUrl: string | undefined;
  selectionMode: boolean;
  selected: boolean;
  onToggleSelect: () => void;
  onOpen: () => void;
  onMatchFiles: () => void;
  onRetryImport: () => void;
  onRetryDownload: () => void;
  onRetryRemoval: () => void;
  onApplyMapping?: () => void;
  applyingMapping?: boolean;
  onDismiss: () => void;
  canEdit: boolean;
  searchOpen: boolean;
  matching: boolean;
  onToggleSearch: () => void;
  onMatch: (mediaItemId: string) => void;
  onRemoveTorrent: () => void;
}) {
  const t = useT();
  const kindLabel = issueKindLabel(t, issue.kind);
  return (
    <li
      id={`issues-${issue.id}`}
      className="list-row items-center gap-3 py-2.5 hover:bg-base-300/40 transition-colors"
    >
      {issue.kind !== "needs_matching" && (
        <SelectBox selectionMode={selectionMode} checked={selected} onToggle={onToggleSelect} />
      )}
      <div className="list-col-grow min-w-0">
        <div className="flex items-center gap-2 min-w-0">
          {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
          <span
            className={`status status-md shrink-0 ${statusClass(issue.kind)}`}
            title={kindLabel}
            aria-label={kindLabel}
          />
          {issue.mediaItemId ? (
            <Link
              to={`/media/${issue.mediaItemId}`}
              className="link link-hover font-medium text-sm truncate min-w-0 max-sm:min-h-6"
            >
              {issue.title}
            </Link>
          ) : (
            <span className="font-medium text-sm truncate min-w-0">{issue.title}</span>
          )}
        </div>
        {issue.kind !== "needs_matching" ? (
          <button
            id={`issue-open-${issue.id}`}
            type="button"
            onClick={onOpen}
            className="block max-w-full truncate text-left text-xs text-base-content/40 hover:text-base-content/70 cursor-pointer transition-colors max-sm:min-h-6"
          >
            {issue.subtitle ?? t("Details")}
          </button>
        ) : (
          issue.subtitle && (
            <div className="truncate text-xs text-base-content/40">{issue.subtitle}</div>
          )
        )}
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 mt-1 text-xs min-w-0">
          <span
            className={`truncate min-w-0 basis-full sm:basis-auto sm:flex-1 ${reasonClass(issue.kind)}`}
            title={issue.reason}
          >
            {issue.reason}
          </span>
          {issue.kind === "import_failed" && (
            <>
              {(issue.download.import_retry_count ?? 0) > 0 && (
                <span className="shrink-0 text-base-content/60">
                  {t("Attempt #%{count}", { count: issue.download.import_retry_count ?? 0 })}
                </span>
              )}
              {issue.download.import_next_retry_at && (
                <span className="shrink-0 text-base-content/60">
                  {t("Next retry: %{time}", {
                    time: formatNextRetry(t, issue.download.import_next_retry_at),
                  })}
                </span>
              )}
            </>
          )}
          {issue.kind === "needs_matching" && (
            <>
              <span className="badge badge-xs badge-ghost">
                {torrentStatusLabel(t, issue.torrent.status)}
              </span>
              {["downloading", "seeding"].includes(issue.torrent.status) && (
                <span className="shrink-0 tabular-nums text-base-content/60">
                  {formatProgress(issue.torrent.progress)}%
                </span>
              )}
            </>
          )}
          {issue.client && (
            <ClientChip id={`issue-client-${issue.id}`} name={issue.client} url={clientUrl} />
          )}
        </div>
        {issue.kind === "needs_matching" && searchOpen && (
          <TorrentMatcher issue={issue} matching={matching} onMatch={onMatch} />
        )}
      </div>
      <div className="flex items-center gap-1 shrink-0 max-sm:row-start-2 max-sm:col-span-full max-sm:justify-end max-sm:-mt-2">
        {issue.kind !== "needs_matching" ? (
          <>
            <PrimaryAction
              issue={issue}
              onMatchFiles={onMatchFiles}
              onRetryImport={onRetryImport}
              onRetryDownload={onRetryDownload}
              onRetryRemoval={onRetryRemoval}
              onApplyMapping={onApplyMapping}
              applyingMapping={applyingMapping}
              onDismiss={onDismiss}
            />
            <IssueMenu
              issue={issue}
              onOpen={onOpen}
              onMatchFiles={onMatchFiles}
              onDismiss={onDismiss}
            />
          </>
        ) : (
          canEdit && (
            <>
              <button
                id={`issue-match-${issue.id}`}
                type="button"
                className="btn btn-sm btn-outline"
                aria-expanded={searchOpen}
                onClick={onToggleSearch}
              >
                <HeroIcon name="magnifying-glass" className="size-4" />
                <span className="hidden sm:inline">{t("Match…")}</span>
              </button>
              <button
                id={`issue-remove-torrent-${issue.id}`}
                type="button"
                className="btn btn-sm btn-ghost btn-square text-error"
                title={t("Remove from client")}
                aria-label={t("Remove from client")}
                onClick={onRemoveTorrent}
              >
                <HeroIcon name="trash" className="size-4" />
              </button>
            </>
          )
        )}
      </div>
    </li>
  );
}

/** The library titles a torrent may belong to, and a search for any other. */
function TorrentMatcher({
  issue: { torrent },
  matching,
  onMatch,
}: {
  issue: TorrentIssue;
  matching: boolean;
  onMatch: (mediaItemId: string) => void;
}) {
  const t = useT();
  return (
    <>
      {torrent.suggestions.length > 0 && (
        <div className="mt-2">
          <span className="text-xs text-base-content/60 mb-1 block">{t("Suggestions:")}</span>
          <div className="flex flex-wrap gap-2">
            {torrent.suggestions.map((suggestion) => (
              <button
                key={suggestion.media_item_id}
                id={`adopt-${torrent.id}-${suggestion.media_item_id}`}
                type="button"
                className="btn btn-xs btn-outline btn-primary h-auto min-h-6 max-w-full whitespace-normal text-left"
                disabled={matching}
                onClick={() => onMatch(suggestion.media_item_id)}
              >
                <span className="line-clamp-2 min-w-0 break-words">{suggestion.title}</span>
                <span className="badge badge-xs ml-1 shrink-0">
                  {Math.round(suggestion.confidence * 100)}%
                </span>
              </button>
            ))}
          </div>
        </div>
      )}
      <LibrarySearchForm
        id={torrent.id}
        disabled={matching}
        onSelect={(item) => onMatch(item.id)}
      />
    </>
  );
}

function PrimaryAction({
  issue,
  onMatchFiles,
  onRetryImport,
  onRetryDownload,
  onRetryRemoval,
  onApplyMapping,
  applyingMapping,
  onDismiss,
}: {
  issue: DownloadIssue;
  onMatchFiles: () => void;
  onRetryImport: () => void;
  onRetryDownload: () => void;
  onRetryRemoval: () => void;
  onApplyMapping?: () => void;
  applyingMapping?: boolean;
  onDismiss: () => void;
}) {
  const t = useT();
  const id = issue.id;
  const suggestion = issue.download.path_mapping_suggestion;
  if (issue.kind === "import_failed" && suggestion && onApplyMapping) {
    return (
      <button
        id={`apply-mapping-${id}`}
        type="button"
        className="btn btn-sm btn-warning"
        disabled={applyingMapping}
        aria-label={t("Apply mapping %{remote} to %{local} and retry", {
          remote: suggestion.remote_prefix,
          local: suggestion.local_prefix,
        })}
        onClick={onApplyMapping}
      >
        {applyingMapping ? (
          <>
            <span className="loading loading-spinner loading-xs" /> {t("Applying…")}
          </>
        ) : (
          t("Apply mapping & retry")
        )}
      </button>
    );
  }
  switch (issue.kind) {
    case "unresolved":
      return (
        <button
          id={`match-files-${id}`}
          type="button"
          className="btn btn-sm btn-outline"
          onClick={onMatchFiles}
        >
          <HeroIcon name="document-magnifying-glass" className="size-4" />
          <span className="hidden sm:inline">{t("Match files…")}</span>
        </button>
      );
    case "import_failed":
      return (
        <button
          id={`retry-import-${id}`}
          type="button"
          className="btn btn-sm btn-outline"
          onClick={onRetryImport}
        >
          <HeroIcon name="arrow-path" className="size-4" />
          <span className="hidden sm:inline">{t("Retry import")}</span>
        </button>
      );
    case "download_failed":
      return (
        <button
          id={`retry-download-${id}`}
          type="button"
          className="btn btn-sm btn-outline"
          onClick={onRetryDownload}
        >
          <HeroIcon name="arrow-path" className="size-4" />
          <span className="hidden sm:inline">{t("Retry")}</span>
        </button>
      );
    case "missing":
      return (
        <button
          id={`dismiss-${id}`}
          type="button"
          className="btn btn-sm btn-ghost"
          onClick={onDismiss}
        >
          <HeroIcon name="x-mark" className="size-4" />
          <span className="hidden sm:inline">{t("Dismiss")}</span>
        </button>
      );
    case "removal_failed":
      return (
        <button
          id={`retry-removal-${id}`}
          type="button"
          className="btn btn-sm btn-outline"
          onClick={onRetryRemoval}
        >
          <HeroIcon name="arrow-path" className="size-4" />
          <span className="hidden sm:inline">{t("Retry removal")}</span>
        </button>
      );
  }
}

/** The "More actions" popover of an issue row: the native popover API, as Elixir does, so rows never clip it. */
function IssueMenu({
  issue,
  onOpen,
  onMatchFiles,
  onDismiss,
}: {
  issue: DownloadIssue;
  onOpen: () => void;
  onMatchFiles: () => void;
  onDismiss: () => void;
}) {
  const t = useT();
  const id = issue.id;
  const list = `issue-menu-list-${id}`;
  const close = (action: () => void) => closing(list, action);
  return (
    <>
      <button
        id={`issue-menu-${id}`}
        type="button"
        className="btn btn-sm btn-ghost btn-square"
        popoverTarget={list}
        style={anchor(`--issue-menu-${id}`)}
        aria-label={t("More actions")}
        title={t("More actions")}
      >
        <HeroIcon name="ellipsis-horizontal" className="size-4" />
      </button>
      <ul
        id={list}
        popover="auto"
        className="dropdown dropdown-end menu w-48 rounded-box bg-base-100 border border-base-300 p-2 shadow-lg"
        style={anchored(`--issue-menu-${id}`)}
      >
        <li>
          <button id={`issue-menu-details-${id}`} type="button" onClick={close(onOpen)}>
            <HeroIcon name="information-circle" className="size-4" /> {t("Details")}
          </button>
        </li>
        {issue.kind === "import_failed" && (
          <li>
            <button id={`issue-menu-match-files-${id}`} type="button" onClick={close(onMatchFiles)}>
              <HeroIcon name="document-magnifying-glass" className="size-4" /> {t("Match files…")}
            </button>
          </li>
        )}
        {issue.kind !== "missing" && (
          <li>
            <button id={`issue-menu-dismiss-${id}`} type="button" onClick={close(onDismiss)}>
              <HeroIcon name="x-mark" className="size-4" /> {t("Dismiss")}
            </button>
          </li>
        )}
      </ul>
    </>
  );
}

/** `IssueComponents.removed_client_alert/1`. */
export function RemovedClientAlert({
  group,
  onClear,
}: {
  group: { client: string; count: number };
  onClear: () => void;
}) {
  const t = useT();
  const slug = slugify(group.client);
  return (
    <div
      id={`removed-client-${slug}`}
      className="alert alert-warning flex flex-col items-start gap-2 sm:flex-row sm:items-center"
    >
      <HeroIcon name="exclamation-triangle" className="w-5 h-5 shrink-0" />
      <div className="min-w-0 flex-1 break-words">
        <div className="font-semibold">
          {t.nt(
            "%{count} download references '%{client}', which Mydia is no longer tracking",
            "%{count} downloads reference '%{client}', which Mydia is no longer tracking",
            group.count,
            { count: group.count, client: group.client },
          )}
        </div>
        <div className="text-sm opacity-80">
          {t(
            "Re-enabling or re-adding a client that holds these same torrents will restore them automatically.",
          )}
        </div>
      </div>
      <button
        id={`clear-removed-client-${slug}`}
        type="button"
        className="btn btn-sm btn-warning"
        onClick={onClear}
      >
        {t("Clear them")}
      </button>
    </div>
  );
}

/** The header's "…" popover (`#downloads-more`). */
export function MoreMenu({ onClearCompleted }: { onClearCompleted: () => void }) {
  const t = useT();
  return (
    <>
      <button
        id="downloads-more"
        type="button"
        className="btn btn-sm btn-ghost btn-square"
        popoverTarget="downloads-more-menu"
        style={anchor("--downloads-more")}
        aria-label={t("More actions")}
        title={t("More actions")}
      >
        <HeroIcon name="ellipsis-horizontal" className="size-4" />
      </button>
      <ul
        id="downloads-more-menu"
        popover="auto"
        className="dropdown dropdown-end menu w-56 rounded-box bg-base-100 border border-base-300 p-2 shadow-lg"
        style={anchored("--downloads-more")}
      >
        <li>
          <button
            id="downloads-clear-completed"
            type="button"
            onClick={() => {
              (
                document.getElementById("downloads-more-menu") as
                  | (HTMLElement & { hidePopover?: () => void })
                  | null
              )?.hidePopover?.();
              onClearCompleted();
            }}
          >
            <HeroIcon name="trash" className="size-4" /> {t("Clear completed…")}
          </button>
        </li>
      </ul>
    </>
  );
}
