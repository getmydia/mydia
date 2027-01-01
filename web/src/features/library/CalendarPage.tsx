import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate, useRouter, useSearch } from "@tanstack/react-router";
import { type AnchorHTMLAttributes, type ReactNode, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { canEditMedia, useMe } from "../../app/auth";
import { copyText } from "../../app/clipboard";
import { backdropUrl, posterUrl, stillUrl } from "../../app/media";
import { useTimeZone } from "../../app/timeDisplay";
import { flash as toastFlash } from "../../components/Flash";
import { getLocale, useT } from "../../i18n";
import { check, Modal } from "../accounts/adminUi";
import { checkData } from "./adminChrome";
import { missingEntrySearchMessage, missingSearchAllMessage } from "./autoSearch";
import {
  type CalendarParams,
  calendarHref,
  DAYS_MAX,
  DAYS_STEP,
  parseCalendarParams,
} from "./calendarParams";
import {
  beginningOfMonth,
  type CalendarView,
  calendarRange,
  eachDay,
  endOfMonth,
  monthGrid,
  resolveWeekStart,
  step,
  todayIn,
} from "./calendarRange";
import {
  episodeCode,
  monthYear,
  shortDateUnpadded,
  shortWeekday,
  weekdayMonthDay,
} from "./dateNames";
import { detailPath } from "./HomePage";
import { Icon } from "./icons";
import { usePageTitle } from "./usePageTitle";

type Entry = components["schemas"]["LibraryCalendarEntry"];
type Status = components["schemas"]["LibraryCalendarStatus"];
type T = ReturnType<typeof useT>;
type Prefs = Record<string, unknown>;

const MONTH_CELL_LIMIT = 3;

/** A client-side link; modified clicks keep the browser's behaviour. */
function Nav({
  href,
  children,
  ...rest
}: AnchorHTMLAttributes<HTMLAnchorElement> & { href: string; children: ReactNode }) {
  const router = useRouter();
  return (
    <a
      {...rest}
      href={href}
      onClick={(e) => {
        if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) {
          return;
        }
        e.preventDefault();
        void router.navigate({ href });
      }}
    >
      {children}
    </a>
  );
}

const statusLabel = (t: T, s: Status) =>
  ({
    upcoming: t("Upcoming"),
    downloading: t.pt("download", "Downloading"),
    downloaded: t.pt("download", "Downloaded"),
    missing: t.pt("download", "Missing"),
  })[s];

const DOT: Record<Status, string> = {
  downloaded: "status-success",
  downloading: "status-info",
  missing: "status-error",
  upcoming: "bg-base-content/30",
};
const BAR: Record<Status, string> = {
  downloaded: "bg-success",
  downloading: "bg-info",
  missing: "bg-error",
  upcoming: "bg-base-content/30",
};
const BADGE: Record<Status, string> = {
  downloaded: "badge-success",
  downloading: "badge-info",
  missing: "badge-error",
  upcoming: "",
};

function StatusDot({
  status,
  className = "",
  labelled = false,
}: {
  status: Status;
  className?: string;
  labelled?: boolean;
}) {
  const t = useT();
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
    <span
      className={`status shrink-0 ${DOT[status]} ${className}`}
      role={labelled ? "img" : undefined}
      aria-label={labelled ? statusLabel(t, status) : undefined}
      aria-hidden={labelled ? undefined : true}
    />
  );
}

function StatusBadge({ status }: { status: Status }) {
  const t = useT();
  return (
    <span className={`badge badge-sm badge-soft shrink-0 gap-1.5 ${BADGE[status]}`}>
      <StatusDot status={status} className="status-xs" />
      {statusLabel(t, status)}
    </span>
  );
}

const typeIcon = (e: Entry) => (e.type === "episode" ? "tv" : "film");
const dim = (e: Entry) => (e.monitored ? "" : "opacity-60");

/** `S01E03 - Episode title`, `S01E03`, or `Movie`. */
function subtitle(t: T, e: Entry): string {
  if (e.type !== "episode") {
    return t("Movie");
  }
  return e.title ? `${episodeCode(e)} - ${e.title}` : episodeCode(e);
}

/** 16:9 artwork: the still, then the backdrop, then the poster, then a type icon. */
function Thumb({
  entry,
  className = "",
  iconClass = "h-6 w-6",
}: {
  entry: Entry;
  className?: string;
  iconClass?: string;
}) {
  const url =
    stillUrl(entry.still_path) ??
    backdropUrl(entry.backdrop_path, "w300") ??
    (entry.poster_path ? posterUrl(entry.poster_path, "w342") : null);
  return (
    <div className={`relative aspect-video shrink-0 overflow-hidden bg-base-300 ${className}`}>
      {url ? (
        <img
          src={url}
          alt=""
          loading="lazy"
          className="h-full w-full object-cover transition-transform duration-300 group-hover:scale-105"
        />
      ) : (
        <div className="flex h-full w-full items-center justify-center">
          <Icon name={typeIcon(entry)} className={`${iconClass} text-base-content/30`} />
        </div>
      )}
    </div>
  );
}

const itemId = (prefix: string, e: Entry) => `${prefix}-${e.type}-${e.id}`;
const entryHref = (e: Entry) => detailPath(e.media_item_type, e.media_item_id);

function AgendaItem({ entry, id }: { entry: Entry; id: string }) {
  const t = useT();
  return (
    <Nav
      href={entryHref(entry)}
      id={id}
      data-status={entry.status}
      data-monitored={String(entry.monitored)}
      className={`group flex items-center gap-3 rounded-box p-2 transition-colors duration-150 hover:bg-base-200 focus-visible:bg-base-200 ${dim(entry)}`}
    >
      <Thumb entry={entry} className="w-24 rounded-lg sm:w-36" />
      <div className="min-w-0 flex-1">
        <p className="truncate font-semibold transition-colors group-hover:text-primary">
          {entry.media_item_title}
        </p>
        <p className="truncate text-sm text-base-content/70">
          <Icon
            name={typeIcon(entry)}
            className="mr-1 inline h-3.5 w-3.5 align-[-2px] opacity-60"
          />
          {subtitle(t, entry)}
        </p>
      </div>
      {!entry.monitored && (
        <Icon name="eye-slash" className="h-4 w-4 shrink-0 text-base-content/50" />
      )}
      <StatusDot status={entry.status} className="sm:hidden" labelled />
      <span className="hidden sm:inline-flex">
        <StatusBadge status={entry.status} />
      </span>
    </Nav>
  );
}

function Agenda({
  id,
  dates,
  byDate,
  today,
  loadMore,
  className = "",
  dayPrefix = "agenda-day",
  itemPrefix = "cal",
  emptyId = "calendar-empty",
}: {
  id: string;
  dates: string[];
  byDate: Map<string, Entry[]>;
  today: string;
  loadMore?: string | null;
  className?: string;
  dayPrefix?: string;
  itemPrefix?: string;
  emptyId?: string;
}) {
  const t = useT();
  const shown = dates.filter((d) => byDate.has(d) || d === today);
  const any = dates.some((d) => byDate.has(d));
  return (
    <div id={id} className={`flex flex-col ${className}`}>
      {!any ? (
        <div
          id={emptyId}
          className="flex flex-col items-center justify-center gap-2 py-16 text-center"
        >
          <div className="mb-2 rounded-full bg-base-200 p-4">
            <Icon name="calendar" className="h-10 w-10 text-base-content/40" />
          </div>
          <h3 className="text-lg font-semibold text-base-content/80">{t("Nothing scheduled")}</h3>
          <p className="max-w-sm text-sm text-base-content/60">
            {t("No episodes or movies are dated in this period. Try another range or filter.")}
          </p>
        </div>
      ) : (
        shown.map((date) => {
          const entries = byDate.get(date) ?? [];
          const isToday = date === today;
          return (
            <section
              key={date}
              id={`${dayPrefix}-${date}`}
              className="pb-2"
              aria-label={weekdayMonthDay(t, date)}
            >
              <h3 className="sticky top-[max(4rem,calc(3.5rem+env(safe-area-inset-top,0px)))] z-10 flex items-center gap-2 border-b border-base-content/10 bg-base-100/95 py-2 backdrop-blur lg:top-0">
                <span
                  className={`grid size-9 place-items-center rounded-full text-sm font-bold tabular-nums ${isToday ? "bg-primary text-primary-content" : "bg-base-200"}`}
                >
                  {Number(date.slice(8))}
                </span>
                <span className={`font-semibold ${isToday ? "text-primary" : ""}`}>
                  {weekdayMonthDay(t, date)}
                </span>
                {isToday && <span className="badge badge-primary badge-sm">{t("Today")}</span>}
                {entries.length > 0 && (
                  <span className="ml-auto text-xs tabular-nums text-base-content/50">
                    {t.nt("%{count} item", "%{count} items", entries.length)}
                  </span>
                )}
              </h3>
              <div className="flex flex-col gap-1 pt-2">
                {entries.map((e) => (
                  <AgendaItem key={itemId(itemPrefix, e)} entry={e} id={itemId(itemPrefix, e)} />
                ))}
                {entries.length === 0 && (
                  <p className="px-2 py-3 text-sm text-base-content/50">
                    {t("Nothing airing today")}
                  </p>
                )}
              </div>
            </section>
          );
        })
      )}
      {loadMore && (
        <div className="flex justify-center pt-4">
          <Nav
            id="calendar-load-more"
            href={loadMore}
            className="btn btn-sm gap-1.5 border-base-content/20"
          >
            <Icon name="chevron-double-down" className="h-4 w-4" />
            {t("Show two more weeks")}
          </Nav>
        </div>
      )}
    </div>
  );
}

function WeekGrid({
  days,
  byDate,
  today,
}: {
  days: string[];
  byDate: Map<string, Entry[]>;
  today: string;
}) {
  const t = useT();
  return (
    <div id="calendar-week" className="hidden grid-cols-7 gap-2 md:grid">
      {days.map((date) => (
        <div
          key={date}
          id={`week-day-${date}`}
          className={`flex min-h-64 flex-col gap-2 rounded-box border p-2 ${date === today ? "border-primary bg-primary/5" : "border-base-content/10 bg-base-200/40"}`}
        >
          <div className="flex items-baseline justify-between px-1">
            <span className="text-xs font-medium tracking-wide text-base-content/60 uppercase">
              {shortWeekday(t, date)}
            </span>
            <span
              className={`grid size-8 place-items-center rounded-full text-sm font-bold tabular-nums ${date === today ? "bg-primary text-primary-content" : ""}`}
            >
              {Number(date.slice(8))}
            </span>
          </div>
          {(byDate.get(date) ?? []).map((e) => (
            <Nav
              key={itemId("cal", e)}
              href={entryHref(e)}
              id={itemId("cal", e)}
              data-status={e.status}
              data-monitored={String(e.monitored)}
              title={e.media_item_title}
              className={`group flex flex-col overflow-hidden rounded-lg bg-base-100 shadow-sm ring-1 ring-base-content/10 transition duration-150 hover:-translate-y-0.5 hover:shadow-md ${dim(e)}`}
            >
              <Thumb entry={e} className="w-full" iconClass="h-5 w-5" />
              <div className="flex gap-1.5 p-1.5">
                <span
                  className={`w-1 shrink-0 rounded-full ${BAR[e.status]}`}
                  role="img"
                  aria-label={statusLabel(t, e.status)}
                />
                <div className="min-w-0">
                  <p className="truncate text-xs font-semibold transition-colors group-hover:text-primary">
                    {e.media_item_title}
                  </p>
                  <p className="truncate text-xs text-base-content/60">
                    {e.type === "episode" ? episodeCode(e) : t("Movie")}
                  </p>
                </div>
              </div>
            </Nav>
          ))}
        </div>
      ))}
    </div>
  );
}

function MonthItem({ entry, id }: { entry: Entry; id?: string }) {
  return (
    <Nav
      href={entryHref(entry)}
      id={id}
      data-status={entry.status}
      data-monitored={String(entry.monitored)}
      title={entry.media_item_title}
      className={`flex min-w-0 items-center gap-1.5 rounded-md px-1 py-0.5 text-xs transition-colors hover:bg-base-300 ${dim(entry)}`}
    >
      <StatusDot status={entry.status} labelled />
      <span className="truncate">
        {entry.type === "episode" && <span className="font-semibold">{episodeCode(entry)} </span>}
        {entry.media_item_title}
      </span>
    </Nav>
  );
}

function MonthGrid({
  grid,
  byDate,
  today,
  dayHref,
}: {
  grid: ReturnType<typeof monthGrid>;
  byDate: Map<string, Entry[]>;
  today: string;
  dayHref: (date: string) => string;
}) {
  const t = useT();
  return (
    <div id="calendar-month" className="hidden md:block">
      <div className="mb-1.5 grid grid-cols-7 gap-1.5">
        {(grid.weeks[0] ?? []).map((date) => (
          <div
            key={date}
            className="py-1 text-center text-xs font-medium tracking-wide text-base-content/60 uppercase"
          >
            {shortWeekday(t, date)}
          </div>
        ))}
      </div>
      <div className="grid grid-cols-7 gap-1.5">
        {grid.weeks.flatMap((week) =>
          week.map((date, col) => {
            const entries = byDate.get(date) ?? [];
            const overflow = entries.length > MONTH_CELL_LIMIT;
            const inMonth =
              Number(date.slice(0, 4)) === grid.month.year &&
              Number(date.slice(5, 7)) === grid.month.month;
            return (
              <div
                key={date}
                id={`month-day-${date}`}
                className={`flex min-h-28 flex-col gap-1 rounded-box border p-1.5 transition-colors ${
                  date === today
                    ? "border-primary bg-primary/5"
                    : `border-base-content/10 ${inMonth ? "bg-base-200/40" : ""}`
                } ${inMonth ? "" : "opacity-50"}`}
              >
                <Nav
                  id={`month-day-link-${date}`}
                  href={dayHref(date)}
                  aria-label={weekdayMonthDay(t, date)}
                  className={`grid size-7 place-items-center self-start rounded-full text-sm font-semibold tabular-nums transition-colors ${date === today ? "bg-primary text-primary-content" : "hover:bg-base-300"}`}
                >
                  {Number(date.slice(8))}
                </Nav>
                {entries.slice(0, MONTH_CELL_LIMIT).map((e) => (
                  <MonthItem
                    key={e.type + e.id}
                    entry={e}
                    id={overflow ? undefined : itemId("cal", e)}
                  />
                ))}
                {overflow && (
                  <details className={`dropdown ${col >= 4 ? "dropdown-end" : ""}`}>
                    <summary className="btn btn-xs btn-block justify-start border-base-content/20">
                      {t("+%{count} more", { count: entries.length - MONTH_CELL_LIMIT })}
                    </summary>
                    <ul
                      id={`month-more-${date}`}
                      className="dropdown-content menu z-20 mt-1 w-72 rounded-box bg-base-100 p-2 shadow-lg ring-1 ring-base-content/10"
                    >
                      <li className="menu-title">{weekdayMonthDay(t, date)}</li>
                      {entries.map((e) => (
                        <li key={e.type + e.id}>
                          <MonthItem entry={e} id={itemId("cal", e)} />
                        </li>
                      ))}
                    </ul>
                  </details>
                )}
              </div>
            );
          }),
        )}
      </div>
    </div>
  );
}

const missingKey = (e: Entry) => `${e.type}-${e.id}`;

/** `CalendarLive.Index.entry_title/1`: the media item's title, else the entry's. */
function missingTitle(e: Entry): string {
  const media = e.media_item_title?.trim();
  if (media) {
    return media;
  }
  return e.title?.trim() ?? "";
}

/** The agenda's "Missing" card (editors only). */
function MissingSection({
  entries,
  total,
  queued,
  onSearch,
  onSearchAll,
}: {
  entries: Entry[];
  total: number;
  queued: Set<string>;
  onSearch: (entry: Entry) => void;
  onSearchAll: () => void;
}) {
  const t = useT();
  return (
    <details
      id="calendar-missing"
      className="collapse-arrow collapse border border-base-content/10 bg-base-200"
      open
    >
      <summary className="collapse-title flex items-center gap-2 font-semibold">
        <Icon name="exclamation-triangle" className="h-5 w-5 text-error" />
        {t.pt("download", "Missing")}
        <span className="badge badge-sm badge-error badge-soft">{total}</span>
      </summary>
      <div className="collapse-content flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <p className="text-sm text-base-content/70">
            {t("Aired in the last 30 days, monitored, and not downloaded.")}
          </p>
          <button
            id="missing-search-all"
            type="button"
            className="btn btn-primary btn-sm gap-1.5"
            onClick={onSearchAll}
          >
            <Icon name="magnifying-glass" className="h-4 w-4" />
            {t("Search all missing")}
          </button>
        </div>
        <ul className="flex flex-col divide-y divide-base-content/10">
          {entries.map((e) => {
            const isQueued = queued.has(missingKey(e));
            return (
              <li
                key={e.type + e.id}
                id={`missing-${e.type}-${e.id}`}
                className="flex items-center gap-3 py-2"
              >
                <Thumb entry={e} className="w-24 rounded-md" iconClass="h-5 w-5" />
                <div className="min-w-0 flex-1">
                  <Nav href={entryHref(e)} className="block truncate font-medium hover:underline">
                    {e.media_item_title}
                  </Nav>
                  <p className="truncate text-sm text-base-content/70">
                    {subtitle(t, e)} - {shortDateUnpadded(t, e.air_date)}
                  </p>
                </div>
                {isQueued && (
                  <span
                    id={`missing-queued-${e.type}-${e.id}`}
                    className="badge badge-soft badge-info badge-sm shrink-0 gap-1"
                  >
                    <Icon name="check" className="h-3.5 w-3.5" />
                    {t("Queued")}
                  </span>
                )}
                <button
                  id={`missing-search-${e.type}-${e.id}`}
                  type="button"
                  className="btn btn-sm shrink-0 gap-1.5 border-base-content/20"
                  onClick={() => onSearch(e)}
                >
                  {isQueued ? (
                    <Icon name="arrow-path" className="h-4 w-4" />
                  ) : (
                    <Icon name="magnifying-glass" className="h-4 w-4" />
                  )}
                  {isQueued ? t("Search again") : t("Search")}
                </button>
              </li>
            );
          })}
        </ul>
        {total > entries.length && (
          <p id="missing-overflow" className="text-sm text-base-content/70">
            {t("Showing %{shown} of %{total} missing items.", { shown: entries.length, total })}
          </p>
        )}
      </div>
    </details>
  );
}

const feedStatusKey = ["accounts", "calendar-feed"] as const;

/** The URL points at the browser's own origin: the configured host is often a placeholder on self-hosted installs. */
function browserFeedUrl(url: string): string {
  try {
    return `${window.location.origin}${new URL(url).pathname}`;
  } catch {
    return url;
  }
}

/**
 * The iCal subscription modal. The plaintext URL exists only in this
 * component's state, right after generating or regenerating (the server keeps
 * a digest): the mutations run with `gcTime: 0` and never hand it to the cache.
 */
function SubscribeModal({ onClose }: { onClose: () => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const status = useQuery({
    queryKey: feedStatusKey,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/accounts/me/calendar-feed");
      if (error || !data) {
        throw new Error("could not load the calendar feed", { cause: error });
      }
      return data;
    },
  });
  const enabled = status.data?.enabled ?? false;
  const setEnabled = (next: boolean) => queryClient.setQueryData(feedStatusKey, { enabled: next });

  const show = (feedUrl: string) => {
    setUrl(browserFeedUrl(feedUrl));
    setCopied(false);
    setEnabled(true);
  };
  // A tab opened before the feed was turned on elsewhere still offers
  // Generate. The server then answers 409 and keeps the link in use; only
  // Regenerate replaces it.
  const generate = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.PUT("/api/v1/accounts/me/calendar-feed");
      if (response.status === 409) {
        setEnabled(true);
        return;
      }
      show(checkData(response.ok, data, error).url);
    },
    gcTime: 0,
    onMutate: () => setError(null),
    onError: () => setError(t("Something went wrong")),
  });
  const issue = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/accounts/me/calendar-feed");
      show(checkData(response.ok, data, error).url);
    },
    gcTime: 0,
    onMutate: () => setError(null),
    onError: () => setError(t("Something went wrong")),
  });
  const disable = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.DELETE("/api/v1/accounts/me/calendar-feed");
      check(response.ok, error);
      setUrl(null);
      setEnabled(false);
    },
    gcTime: 0,
    onMutate: () => setError(null),
    onError: () => setError(t("Something went wrong")),
  });

  return (
    <Modal id="calendar-subscribe" title={t("Subscribe to this calendar")} onClose={onClose}>
      <div className="flex flex-col gap-3">
        <p className="text-sm text-base-content/70">
          {t(
            "Add your release calendar to Google Calendar, Apple Calendar or any app that can subscribe to an iCal link.",
          )}
        </p>
        {error && (
          <div role="alert" className="alert alert-error">
            <span>{error}</span>
          </div>
        )}
        {url ? (
          <>
            <div className="flex items-center gap-2">
              <input
                id="feed-url"
                type="text"
                readOnly
                value={url}
                aria-label={t("Calendar feed URL")}
                className="input input-sm w-full font-mono"
                onFocus={(e) => e.currentTarget.select()}
              />
              <button
                id="feed-copy"
                type="button"
                className="btn btn-sm btn-primary"
                onClick={async () => setCopied(await copyText(url))}
              >
                {copied ? t("Copied") : t("Copy")}
              </button>
            </div>
            <p className="text-xs text-base-content/60">
              {t("This link is shown only once. Copy it now.")}
            </p>
          </>
        ) : enabled ? (
          <p className="text-sm">
            {t(
              "Your feed is on. The link is only shown when it is created, so regenerate it to get a new one.",
            )}
          </p>
        ) : (
          <p className="text-sm">{t("The feed is off. Generate a link to turn it on.")}</p>
        )}
        <div role="alert" className="alert alert-warning alert-soft text-sm">
          <Icon name="exclamation-triangle" className="h-4 w-4" />
          <span>
            {t("Anyone with this link can see your calendar. Regenerate it if it leaks.")}
          </span>
        </div>
      </div>
      <div className="modal-action">
        {!enabled && (
          <button
            id="feed-generate"
            type="button"
            className="btn btn-sm btn-primary"
            disabled={generate.isPending}
            onClick={() => generate.mutate()}
          >
            {t("Generate link")}
          </button>
        )}
        {enabled && (
          <button
            id="feed-regenerate"
            type="button"
            className="btn btn-sm"
            disabled={issue.isPending}
            onClick={() =>
              window.confirm(t("The current link will stop working. Continue?")) && issue.mutate()
            }
          >
            {t("Regenerate")}
          </button>
        )}
        {enabled && (
          <button
            id="feed-disable"
            type="button"
            className="btn btn-ghost btn-sm text-error"
            disabled={disable.isPending}
            onClick={() => disable.mutate()}
          >
            {t("Turn off")}
          </button>
        )}
        <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
          {t("Close")}
        </button>
      </div>
    </Modal>
  );
}

const capitalize = (s: string) => (s ? s.charAt(0).toUpperCase() + s.slice(1) : s);

/** `/calendar`: agenda, week and month views; the whole state lives in the URL. */
export function CalendarPage() {
  const t = useT();
  usePageTitle(t("Calendar"));
  const navigate = useNavigate();
  const me = useMe();
  const [subscribe, setSubscribe] = useState(false);
  const raw = useSearch({ strict: false }) as Record<string, unknown>;
  const params = parseCalendarParams(raw);

  const prefs: Prefs = me.data?.preferences ?? {};
  const zone = useTimeZone();
  const weekStart = resolveWeekStart(prefs.week_start, getLocale());
  const canEdit = canEditMedia(me.data?.role);
  // Recomputed on every render, so a tab left open past midnight moves on.
  const today = todayIn(zone);
  const date = params.date ?? today;
  const range = calendarRange(params.view, date, params.days, weekStart);

  const href = (over: Partial<CalendarParams>) => calendarHref({ ...params, ...over }, today);

  const entries = useQuery({
    queryKey: ["library", "calendar", range.from, range.to, params.type, params.monitored],
    queryFn: async (): Promise<Entry[]> => {
      const { data, error } = await api.GET("/api/v1/library/calendar", {
        params: {
          query: {
            from: range.from,
            to: range.to,
            ...(params.type !== "all" ? { type: params.type } : {}),
            ...(params.monitored ? { monitored: true } : {}),
          },
        },
      });
      if (error || !data) {
        throw new Error("could not load the calendar", { cause: error });
      }
      return data;
    },
    placeholderData: keepPreviousData,
  });
  const missing = useQuery({
    queryKey: ["library", "calendar-missing"],
    enabled: params.view === "agenda" && canEdit,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/library/calendar/missing");
      if (error || !data) {
        throw new Error("could not load the missing items", { cause: error });
      }
      return data;
    },
  });
  const [missingQueued, setMissingQueued] = useState<Set<string>>(new Set());
  const markMissingQueued = (entries: Entry[]) =>
    setMissingQueued((current) => {
      const next = new Set(current);
      for (const entry of entries) {
        next.add(missingKey(entry));
      }
      return next;
    });
  const searchMissing = useMutation({
    mutationFn: async (entry: Entry) => {
      const { data, error, response } = await api.POST("/api/v1/library/calendar/missing/search", {
        body: { type: entry.type, id: entry.id },
      });
      if (response.status === 404) {
        return { entry, notFound: true as const };
      }
      if (error || !data || !response.ok) {
        throw new Error("could not queue the search", { cause: error });
      }
      return { entry, notFound: false as const, data };
    },
    onSuccess: (result) => {
      if (result.notFound) {
        toastFlash("info", t("That item is no longer missing"));
        return;
      }
      markMissingQueued([result.entry]);
      toastFlash(
        "info",
        missingEntrySearchMessage(t, missingTitle(result.entry), result.data.conflict),
      );
    },
    onError: () => toastFlash("error", t("Could not queue the search")),
  });
  const searchMissingAll = useMutation({
    mutationFn: async (entries: Entry[]) => {
      const { data, error, response } = await api.POST(
        "/api/v1/library/calendar/missing/search-all",
      );
      if (error || !data || !response.ok) {
        throw new Error("could not queue the searches", { cause: error });
      }
      return { data, entries };
    },
    onSuccess: ({ data, entries }) => {
      if (data.total > 0 && entries.length > 0) {
        markMissingQueued(entries);
      }
      toastFlash("info", missingSearchAllMessage(t, data));
    },
    onError: () => toastFlash("error", t("Could not queue the search")),
  });

  const byDate = new Map<string, Entry[]>();
  for (const e of entries.data ?? []) {
    byDate.set(e.air_date, [...(byDate.get(e.air_date) ?? []), e]);
  }

  const views: [CalendarView, string, "list-bullet" | "view-columns" | "calendar"][] = [
    ["agenda", t("Agenda"), "list-bullet"],
    ["week", t("Week"), "view-columns"],
    ["month", t("Month"), "calendar"],
  ];
  const periodTitle =
    params.view === "month"
      ? capitalize(monthYear(t, date))
      : `${shortDateUnpadded(t, range.from)} - ${shortDateUnpadded(t, range.to)}`;
  const onToday = today >= range.from && today <= range.to;
  const loadMore =
    params.view === "agenda" && params.days < DAYS_MAX
      ? href({ days: params.days + DAYS_STEP })
      : null;
  const monthDays = eachDay(beginningOfMonth(date), endOfMonth(date));
  const weekDays = eachDay(range.from, range.to);

  const changeFilter = (next: Partial<CalendarParams>) => void navigate({ href: href(next) });
  const btn = "btn btn-sm join-item border-base-content/20";

  return (
    <div className="flex flex-col gap-4">
      <header id="calendar-header" className="flex flex-col gap-3">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <h1 id="calendar-heading" className="text-3xl font-bold">
            {t("Calendar")}
          </h1>
          {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
          <div
            id="calendar-view-switcher"
            className="join"
            role="group"
            aria-label={t("Calendar view")}
          >
            {views.map(([value, label, icon]) => (
              <Nav
                key={value}
                id={`calendar-view-${value}`}
                href={href({ view: value })}
                aria-current={params.view === value ? "page" : undefined}
                aria-label={label}
                className={`btn btn-sm join-item gap-1.5 ${params.view === value ? "btn-primary" : "border-base-content/20"}`}
              >
                <Icon name={icon} className="h-4 w-4" />
                <span className="hidden sm:inline">{label}</span>
              </Nav>
            ))}
          </div>
        </div>

        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex min-w-0 items-center gap-2">
            <div className="join">
              <Nav
                id="calendar-prev"
                href={href({ date: step(params.view, date, "prev") })}
                className={`${btn} btn-square`}
                aria-label={t("Previous")}
                title={t("Previous")}
              >
                <Icon name="chevron-left" className="h-4 w-4" />
              </Nav>
              <Nav
                id="calendar-today"
                href={href({ date: today })}
                className={`${btn} ${onToday ? "text-primary" : ""}`}
              >
                {t("Today")}
              </Nav>
              <Nav
                id="calendar-next"
                href={href({ date: step(params.view, date, "next") })}
                className={`${btn} btn-square`}
                aria-label={t("Next")}
                title={t("Next")}
              >
                <Icon name="chevron-right" className="h-4 w-4" />
              </Nav>
            </div>
            <h2 id="calendar-period-title" className="truncate text-lg font-semibold">
              {periodTitle}
            </h2>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <form
              id="calendar-filter-form"
              className="flex items-center gap-2"
              onSubmit={(e) => e.preventDefault()}
            >
              <select
                name="type"
                aria-label={t("Filter by media type")}
                className="select select-sm w-auto"
                value={params.type}
                onChange={(e) => changeFilter({ type: e.target.value as CalendarParams["type"] })}
              >
                <option value="all">{t("All Media")}</option>
                <option value="tv_show">{t("TV Shows")}</option>
                <option value="movie">{t("Movies")}</option>
              </select>
              <div className="filter">
                <input
                  id="calendar-monitored-only"
                  type="checkbox"
                  name="monitored"
                  className="btn btn-sm"
                  aria-label={t("Monitored only")}
                  checked={params.monitored}
                  onChange={(e) => changeFilter({ monitored: e.target.checked })}
                />
              </div>
            </form>
            <button
              id="calendar-subscribe"
              type="button"
              className="btn btn-ghost btn-sm"
              onClick={() => setSubscribe(true)}
            >
              <Icon name="rss" className="h-4 w-4" />
              {t("Subscribe")}
            </button>
          </div>
        </div>

        <div
          id="calendar-legend"
          className="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-base-content/70"
        >
          {(["upcoming", "downloading", "downloaded", "missing"] as const).map((s) => (
            <span key={s} className="inline-flex items-center gap-1.5">
              <StatusDot status={s} />
              {statusLabel(t, s)}
            </span>
          ))}
          <span className="inline-flex items-center gap-1.5">
            <Icon name="eye-slash" className="h-3.5 w-3.5" />
            {t("Not monitored (dimmed)")}
          </span>
        </div>
      </header>

      {params.view === "agenda" && (
        <>
          {canEdit && missing.data && missing.data.entries.length > 0 && (
            <MissingSection
              entries={missing.data.entries}
              total={missing.data.total}
              queued={missingQueued}
              onSearch={(entry) => searchMissing.mutate(entry)}
              onSearchAll={() => searchMissingAll.mutate(missing.data.entries)}
            />
          )}
          <Agenda
            id="calendar-agenda"
            dates={weekDays}
            byDate={byDate}
            today={today}
            loadMore={loadMore}
          />
        </>
      )}
      {params.view === "week" && (
        <>
          <WeekGrid days={weekDays} byDate={byDate} today={today} />
          <Agenda
            id="calendar-week-agenda"
            className="md:hidden"
            dates={weekDays}
            byDate={byDate}
            today={today}
            dayPrefix="m-agenda-day"
            itemPrefix="cal-m"
            emptyId="calendar-m-empty"
          />
        </>
      )}
      {params.view === "month" && (
        <>
          <MonthGrid
            grid={monthGrid(date, weekStart)}
            byDate={byDate}
            today={today}
            dayHref={(d) => href({ view: "agenda", date: d })}
          />
          <Agenda
            id="calendar-month-agenda"
            className="md:hidden"
            dates={monthDays}
            byDate={byDate}
            today={today}
            dayPrefix="m-agenda-day"
            itemPrefix="cal-m"
            emptyId="calendar-m-empty"
          />
        </>
      )}

      {subscribe && <SubscribeModal onClose={() => setSubscribe(false)} />}
    </div>
  );
}
