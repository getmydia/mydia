import {
  type InfiniteData,
  keepPreviousData,
  useInfiniteQuery,
  useQueryClient,
} from "@tanstack/react-query";
import { useNavigate, useSearch } from "@tanstack/react-router";
import { useCallback, useEffect } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useMe } from "../../app/auth";
import { useEventPayload } from "../../app/events";
import { useT } from "../../i18n";
import { addDays, todayIn } from "../library/calendarRange";
import { shortDateUnpadded } from "../library/dateNames";
import {
  hasJobFailureDetails,
  hasSearchDetails,
  JobFailureDetails,
  SearchDetails,
} from "./EventDetails";
import { Icon, type IconName } from "./icons";
import {
  detail,
  FEED_HIDDEN_TYPES,
  fieldLabel,
  presentation,
  SIMPLE_CHANGE_FIELDS,
  sortedKeys,
} from "./presentation";

type ActivityView = components["schemas"]["ActivityView"];
type ActivityPage = components["schemas"]["ActivityPage"];
export type Category = components["schemas"]["ActivityCategory"];
export type DatePreset = components["schemas"]["ActivityDatePreset"];
type T = ReturnType<typeof useT>;

const activityKey = (category: Category, date: DatePreset) =>
  ["system", "activity", category, date] as const;

/** `@page_size`. */
const PAGE_SIZE = 50;

/** `@chips`: value, icon and active style, in order. */
const CHIPS: { value: Category; icon: IconName; active: string; idle: string }[] = [
  { value: "all", icon: "squares-2x2", active: "btn-primary", idle: "btn-ghost" },
  { value: "media", icon: "film", active: "btn-primary", idle: "btn-ghost" },
  { value: "downloads", icon: "arrow-down-tray", active: "btn-primary", idle: "btn-ghost" },
  { value: "requests", icon: "inbox-arrow-down", active: "btn-primary", idle: "btn-ghost" },
  { value: "search", icon: "magnifying-glass", active: "btn-primary", idle: "btn-ghost" },
  { value: "system", icon: "cog-6-tooth", active: "btn-primary", idle: "btn-ghost" },
  { value: "playback", icon: "play", active: "btn-primary", idle: "btn-ghost" },
  { value: "plugin", icon: "puzzle-piece", active: "btn-primary", idle: "btn-ghost" },
  {
    value: "errors",
    icon: "exclamation-triangle",
    active: "btn-error",
    idle: "btn-ghost text-error/70 hover:text-error",
  },
];

const PRESETS: DatePreset[] = ["all", "today", "yesterday", "week", "month"];

/** The URL search: `category` and `date`, each dropped when it is the default `all` or not a known value. */
export type ActivitySearch = {
  category?: Exclude<Category, "all">;
  date?: Exclude<DatePreset, "all">;
};

export function activitySearch(raw: Record<string, unknown>): ActivitySearch {
  const category = CHIPS.find((c) => c.value !== "all" && c.value === raw.category)?.value;
  const date = PRESETS.find((p) => p !== "all" && p === raw.date);
  return {
    ...(category ? { category: category as ActivitySearch["category"] } : {}),
    ...(date ? { date: date as ActivitySearch["date"] } : {}),
  };
}

function chipLabel(t: T, value: Category): string {
  switch (value) {
    case "all":
      return t("All");
    case "media":
      return t("Media");
    case "downloads":
      return t("Downloads");
    case "requests":
      return t("Requests");
    case "search":
      return t.pt("search", "Search");
    case "system":
      return t("System");
    case "playback":
      return t("Playback");
    case "plugin":
      return t("Plugins");
    case "errors":
      return t("Errors");
  }
}

function presetLabel(t: T, preset: DatePreset): string {
  return {
    all: t("All"),
    today: t("Today"),
    yesterday: t("Yesterday"),
    week: t("7 Days"),
    month: t("30 Days"),
  }[preset];
}

const CATEGORIES = ["media", "downloads", "requests", "search", "system", "playback", "plugin"];
const categoryLabel = (t: T, c: string) => (CATEGORIES.includes(c) ? t.pt("event category", c) : c);

const severityLabel = (t: T, s: string) =>
  s === "error" || s === "warning" ? t.pt("severity", s) : s;
const severityBadge = (s: string) =>
  s === "error"
    ? "badge-error"
    : s === "warning"
      ? "badge-warning"
      : s === "info"
        ? "badge-info"
        : "badge-ghost";

const actorIcon = (actor: string | null | undefined): IconName =>
  actor === "user" ? "user" : actor === "job" ? "cog-6-tooth" : "computer-desktop";

/** `EventText.title/2`. */
function eventTitle(t: T, event: ActivityView): string {
  const p = presentation(event);
  if (p.untranslated) {
    return p.title;
  }
  return p.context ? t.pt(p.context, p.title) : t(p.title);
}

/** `event_summary/1`: `"title: detail"`, or the title alone. */
function summary(t: T, event: ActivityView): string {
  const title = eventTitle(t, event);
  const d = detail(event);
  return d === null ? title : t("%{title}: %{detail}", { title, detail: d });
}

/** `relative_time/2`; past a week, the date in the viewer's zone. */
function relativeTime(t: T, iso: string, zone: string | null, now: Date): string {
  const at = new Date(iso);
  const diff = Math.floor((now.getTime() - at.getTime()) / 1000);
  if (diff < 60) {
    return t("just now");
  }
  if (diff < 3600) {
    return t.nt("%{count} minute ago", "%{count} minutes ago", Math.floor(diff / 60));
  }
  if (diff < 86_400) {
    return t.nt("%{count} hour ago", "%{count} hours ago", Math.floor(diff / 3600));
  }
  if (diff < 604_800) {
    return t.nt("%{count} day ago", "%{count} days ago", Math.floor(diff / 86_400));
  }
  return shortDateUnpadded(t, todayIn(zone, at));
}

/** `DateFilter.matches?/4`, for a live event: `today`/`yesterday` are calendar days in `zone`. */
function matchesDate(iso: string, preset: DatePreset, zone: string | null, now: Date): boolean {
  const at = new Date(iso);
  switch (preset) {
    case "today":
      return todayIn(zone, at) === todayIn(zone, now);
    case "yesterday":
      return todayIn(zone, at) === addDays(todayIn(zone, now), -1);
    case "week":
      return at.getTime() >= now.getTime() - 7 * 86_400_000;
    case "month":
      return at.getTime() >= now.getTime() - 30 * 86_400_000;
    case "all":
      return true;
  }
}

/** `handle_info({:event_created, ...})`: whether a live event belongs in the feed as filtered. */
function matchesFilters(
  event: ActivityView,
  category: Category,
  date: DatePreset,
  zone: string | null,
): boolean {
  if (FEED_HIDDEN_TYPES.includes(event.type)) {
    return false;
  }
  const inCategory =
    category === "all"
      ? true
      : category === "errors"
        ? event.severity === "error"
        : event.category === category;
  return inCategory && matchesDate(event.inserted_at, date, zone, new Date());
}

const CHANGED_FIELD_CONTEXT = new Set([
  "title",
  "year",
  "monitored",
  "category",
  "poster_override",
  "overview",
  "poster",
  "backdrop",
  "tagline",
  "rating",
  "runtime",
  "genres",
  "cast",
  "crew",
]);

/** `EventText.field_label/1`. */
function changedFieldLabel(t: T, field: unknown): string {
  if (typeof field !== "string") {
    return fieldLabel(field);
  }
  const label = fieldLabel(field);
  if (CHANGED_FIELD_CONTEXT.has(field)) {
    return t.pt("changed field", label);
  }
  if (
    ["original_title", "monitor_new_seasons", "category_override", "tmdb_id", "tvdb_id"].includes(
      field,
    )
  ) {
    return t(label);
  }
  return label;
}

type ChangeValue = { text: string; none: boolean };

/** `format_change_value/2`. */
function changeValue(t: T, field: string, value: unknown): ChangeValue {
  if (field === "monitored" && typeof value === "boolean") {
    return {
      text: value ? t.pt("monitoring", "monitored") : t.pt("monitoring", "not monitored"),
      none: false,
    };
  }
  if (field === "monitor_new_seasons" && value === "all") {
    return { text: t("all seasons"), none: false };
  }
  if (field === "monitor_new_seasons" && value === "none") {
    return { text: t("no seasons"), none: false };
  }
  if (field === "poster_override" && typeof value === "string") {
    return { text: t("custom poster"), none: false };
  }
  if (value === null || value === undefined) {
    return { text: t("none"), none: true };
  }
  return { text: String(value), none: false };
}

/** `format_metadata_change_value/2`. */
function metadataChangeValue(t: T, field: unknown, value: unknown): ChangeValue {
  const none = { text: t("none"), none: true };
  const isInt = typeof value === "number" && Number.isInteger(value);
  if (field === "rating" && typeof value === "number") {
    return { text: `${value}/10`, none: false };
  }
  if (field === "genres" && isInt) {
    return { text: t.nt("%{count} genre", "%{count} genres", value), none: false };
  }
  if ((field === "cast" || field === "crew") && value === 0) {
    return none;
  }
  if ((field === "cast" || field === "crew") && isInt) {
    return { text: t.nt("%{count} member", "%{count} members", value), none: false };
  }
  if (value === true) {
    return { text: t("added"), none: false };
  }
  if (value === null || value === undefined) {
    return none;
  }
  return { text: String(value), none: false };
}

type Change = { field: string; old: ChangeValue; new: ChangeValue };

const isMap = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** `format_change_details/1`: the simple fields (in key order), then the metadata fields. */
function changeDetails(t: T, changes: Record<string, unknown>): Change[] {
  const simple = sortedKeys(changes)
    .filter((f) => SIMPLE_CHANGE_FIELDS.includes(f))
    .map((f) => {
      const c = isMap(changes[f]) ? changes[f] : {};
      return {
        field: changedFieldLabel(t, f),
        old: changeValue(t, f, c.old),
        new: changeValue(t, f, c.new),
      };
    });
  const fields = changes.metadata_fields;
  const meta = Array.isArray(fields)
    ? fields.map((fc) => {
        const c = isMap(fc) ? fc : {};
        return {
          field: changedFieldLabel(t, c.field),
          old: metadataChangeValue(t, c.field, c.old),
          new: metadataChangeValue(t, c.field, c.new),
        };
      })
    : [];
  return [...simple, ...meta];
}

function updateChanges(event: ActivityView): Record<string, unknown> | null {
  const changes = (event.metadata as Record<string, unknown>).changes;
  return event.type === "media_item.updated" && isMap(changes) && Object.keys(changes).length > 0
    ? changes
    : null;
}

const SEVERITY_BORDER: Record<string, string> = {
  error: "border-l-error",
  warning: "border-l-warning",
  info: "border-l-base-300",
};
const SEVERITY_ICON: Record<string, string> = {
  error: "bg-error/10 text-error",
  warning: "bg-warning/10 text-warning",
  info: "bg-base-200 text-base-content/60",
};

function EventRow({ event, zone, now }: { event: ActivityView; zone: string | null; now: Date }) {
  const t = useT();
  const changes = updateChanges(event);
  return (
    <li
      id={`events-${event.id}`}
      className={`card border-l-4 bg-base-100 shadow-sm transition-shadow hover:shadow ${SEVERITY_BORDER[event.severity] ?? ""}`}
    >
      <div className="card-body p-4">
        <div className="flex items-start gap-3">
          <div
            className={`flex h-9 w-9 flex-shrink-0 items-center justify-center rounded-full ${SEVERITY_ICON[event.severity] ?? ""}`}
          >
            <Icon name={presentation(event).icon} className="h-4 w-4" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex items-start justify-between gap-2">
              <p className="font-medium">{summary(t, event)}</p>
              {event.severity !== "info" && (
                <span className={`badge badge-sm flex-shrink-0 ${severityBadge(event.severity)}`}>
                  {severityLabel(t, event.severity)}
                </span>
              )}
            </div>
            <div className="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1 text-sm text-base-content/60">
              <span className="flex items-center gap-1">
                <Icon name={actorIcon(event.actor_type)} className="h-3.5 w-3.5" />
                {/* `actor_label` is an English msgid for known actors, the job's name otherwise. */}
                {t(event.actor_label)}
              </span>
              <span className="flex items-center gap-1">
                <Icon name="clock" className="h-3.5 w-3.5" />
                <time dateTime={event.inserted_at}>
                  {relativeTime(t, event.inserted_at, zone, now)}
                </time>
              </span>
              <span className="badge badge-ghost badge-sm capitalize">
                {categoryLabel(t, event.category)}
              </span>
            </div>
          </div>
        </div>
        {changes && (
          <details className="group mt-3">
            <summary className="flex cursor-pointer items-center gap-1.5 text-sm text-base-content/60 hover:text-base-content">
              <Icon
                name="chevron-right"
                className="h-4 w-4 transition-transform group-open:rotate-90"
              />
              {t("View changes")}
            </summary>
            <div className="mt-3 ml-5 overflow-x-auto">
              <table className="table table-sm">
                <thead>
                  <tr className="text-base-content/50">
                    <th>{t("Field")}</th>
                    <th>{t("Before")}</th>
                    <th>{t("After")}</th>
                  </tr>
                </thead>
                <tbody>
                  {changeDetails(t, changes).map((c, i) => (
                    // biome-ignore lint/suspicious/noArrayIndexKey: rows of one entry's stored change list, read-only and in a fixed order; the position is their identity
                    <tr key={i}>
                      <td className="font-medium">{c.field}</td>
                      <td className="text-base-content/50">
                        <span className={c.old.none ? "italic" : undefined}>{c.old.text}</span>
                      </td>
                      <td className="text-success">
                        <span className={c.new.none ? "italic text-base-content/50" : undefined}>
                          {c.new.text}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </details>
        )}
        {hasJobFailureDetails(event) && <JobFailureDetails event={event} />}
        {hasSearchDetails(event) && <SearchDetails event={event} />}
      </div>
    </li>
  );
}

/** `/activity`: the activity feed (`ActivityLive.Index`); the filters live in the URL. */
export function ActivityPage() {
  const t = useT();
  const me = useMe();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const search = activitySearch(useSearch({ strict: false }) as Record<string, unknown>);
  const category: Category = search.category ?? "all";
  const date: DatePreset = search.date ?? "all";
  const prefs = me.data?.preferences ?? {};
  const zone = typeof prefs.time_zone === "string" ? prefs.time_zone : null;

  useEffect(() => {
    document.title = `${t("Activity")} · Mydia`;
  }, [t]);

  const feed = useInfiniteQuery({
    queryKey: activityKey(category, date),
    initialPageParam: 0,
    queryFn: async ({ pageParam }): Promise<ActivityPage> => {
      const { data, error } = await api.GET("/api/v1/system/activity", {
        params: {
          query: {
            ...(category !== "all" ? { category } : {}),
            ...(date !== "all" ? { date } : {}),
            offset: pageParam,
          },
        },
      });
      if (error || !data) {
        throw new Error("could not load the activity feed", { cause: error });
      }
      return data;
    },
    getNextPageParam: (last, pages) => (last.has_more ? pages.length * PAGE_SIZE : undefined),
    // Keep the chips and rows on screen while a new filter loads.
    placeholderData: keepPreviousData,
  });

  // A live entry goes on top when it matches the filters (`stream_insert(at: 0)`).
  const onCreated = useCallback(
    (payload: unknown) => {
      const event = (payload as { event?: ActivityView } | null)?.event;
      if (!event?.id || !matchesFilters(event, category, date, zone)) {
        return;
      }
      queryClient.setQueryData<InfiniteData<ActivityPage, number>>(
        activityKey(category, date),
        (old) => {
          if (!old || old.pages.some((p) => p.items.some((i) => i.id === event.id))) {
            return old;
          }
          const [first, ...rest] = old.pages;
          if (!first) {
            return old;
          }
          return { ...old, pages: [{ ...first, items: [event, ...first.items] }, ...rest] };
        },
      );
    },
    [queryClient, category, date, zone],
  );
  useEventPayload("activity.created", onCreated);

  const setFilter = (over: { category?: Category; date?: DatePreset }) => {
    const next = { category, date, ...over };
    void navigate({
      to: "/activity",
      search: activitySearch(next),
    });
  };

  // A row is shown once even when a later page repeats it (offsets shift as live rows arrive).
  const seen = new Set<string>();
  const events = (feed.data?.pages ?? [])
    .flatMap((p) => p.items)
    .filter((e) => !seen.has(e.id) && !!seen.add(e.id));
  const chips = feed.data?.pages[0]?.categories ?? [];
  const now = new Date();

  return (
    <div>
      <div className="mb-6 flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div>
          <h1 id="activity-heading" className="text-3xl font-bold">
            {t("Activity Feed")}
          </h1>
          <p className="mt-1 text-base-content/70">{t("Recent events and system activity")}</p>
        </div>
      </div>

      <div className="card mb-6 bg-base-100 shadow-sm">
        <div className="card-body p-4">
          <div className="flex flex-col gap-4 lg:flex-row lg:items-center">
            <div className="flex-1">
              <div className="mb-2 flex items-center gap-2 lg:mb-0 lg:hidden">
                <Icon name="funnel" className="h-4 w-4 text-base-content/50" />
                <span className="text-xs font-medium tracking-wide text-base-content/50 uppercase">
                  {t("Category")}
                </span>
              </div>
              {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
              <div role="group" aria-label={t("Category")} className="flex flex-wrap gap-1">
                {CHIPS.filter((c) => chips.includes(c.value)).map((c) => (
                  <button
                    key={c.value}
                    type="button"
                    className={`btn btn-sm gap-1 ${category === c.value ? c.active : c.idle}`}
                    aria-pressed={category === c.value}
                    onClick={() => setFilter({ category: c.value })}
                  >
                    <Icon name={c.icon} className="h-4 w-4" />
                    {chipLabel(t, c.value)}
                  </button>
                ))}
              </div>
            </div>

            <div className="divider divider-horizontal mx-0 hidden lg:flex" />

            <div className="flex-shrink-0">
              <div className="mb-2 flex items-center gap-2 lg:mb-0 lg:hidden">
                <Icon name="calendar" className="h-4 w-4 text-base-content/50" />
                <span className="text-xs font-medium tracking-wide text-base-content/50 uppercase">
                  {t("Time Period")}
                </span>
              </div>
              {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
              <div
                id="activity-date-filter"
                role="group"
                aria-label={t("Time period")}
                className="join join-vertical w-full sm:join-horizontal sm:w-auto"
              >
                {PRESETS.map((p) => (
                  <button
                    key={p}
                    type="button"
                    className={`btn join-item btn-sm gap-1.5 ${date === p ? "btn-primary" : "border-base-content/20 dark:hover:bg-base-300"}`}
                    aria-pressed={date === p}
                    onClick={() => setFilter({ date: p })}
                  >
                    {presetLabel(t, p)}
                  </button>
                ))}
              </div>
            </div>
          </div>
        </div>
      </div>

      {feed.isError && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {feed.isSuccess && events.length === 0 ? (
        <div id="events-empty-state" className="card bg-base-100 shadow-sm">
          <div className="card-body py-12 text-center">
            <Icon name="inbox" className="mx-auto mb-3 h-12 w-12 text-base-content/20" />
            <p className="font-medium text-base-content/70">{t("No events found")}</p>
            <p className="mt-1 text-sm text-base-content/50">
              {category === "all" && date === "all"
                ? t("Events will appear here as activity happens.")
                : date !== "all"
                  ? t("Try a different time period.")
                  : t("Try selecting a different category.")}
            </p>
          </div>
        </div>
      ) : (
        <ul id="events" aria-labelledby="activity-heading" className="space-y-2">
          {events.map((e) => (
            <EventRow key={e.id} event={e} zone={zone} now={now} />
          ))}
        </ul>
      )}

      {feed.hasNextPage && (
        <div className="mt-6 flex justify-center">
          <button
            type="button"
            className="btn btn-outline btn-sm gap-2"
            disabled={feed.isFetchingNextPage}
            onClick={() => void feed.fetchNextPage()}
          >
            <Icon name="arrow-down" className="h-4 w-4" />
            {t("Load more")}
          </button>
        </div>
      )}
    </div>
  );
}
