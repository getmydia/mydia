import { getLocale } from "../i18n";
import { useBootstrap, useMe } from "./auth";

/** `Mydia.TimeDisplay`: the zone and clock the web UI renders timestamps in. */
export type TimeDisplay = { timeZone: string; clock: "h12" | "h24" };

const known = (zone: unknown): zone is string => {
  if (typeof zone !== "string" || zone.trim() === "") {
    return false;
  }
  try {
    new Intl.DateTimeFormat("en-US", { timeZone: zone });
    return true;
  } catch {
    return false;
  }
};

/**
 * The zone the user's times and local days are shown in (`TimeDisplay.resolve/3`): the
 * `time_zone` preference when it names a known zone, else the server's (`TZ`), else UTC.
 */
export function useTimeZone(): string {
  const stored = useMe().data?.preferences?.time_zone;
  const instance = useBootstrap().data?.instance_time_zone;
  return known(stored) ? stored : known(instance) ? instance : "UTC";
}

/** The user's preferences with `time_zone` resolved, for the formatters that take preferences. */
export function useTimePrefs(): Record<string, unknown> {
  const prefs = useMe().data?.preferences;
  const time_zone = useTimeZone();
  return { ...prefs, time_zone };
}

/** The clock of `prefs`: `auto` is a 12-hour clock for English, a 24-hour clock otherwise. */
function clockOf(prefs: Record<string, unknown>): TimeDisplay["clock"] {
  const format = prefs.clock_format;
  return format === "12" || (format !== "24" && getLocale() === "en") ? "h12" : "h24";
}

export function useTimeDisplay(): TimeDisplay {
  return { timeZone: useTimeZone(), clock: clockOf(useMe().data?.preferences ?? {}) };
}

export type Preset = "date" | "time" | "time_seconds" | "datetime";

/** `MydiaWeb.DateTimeFormat.format/3` (`%b %-d, %Y, %H:%M` and friends); "—" for nil. */
export function formatDisplay(
  iso: string | null | undefined,
  preset: Preset,
  display: TimeDisplay,
): string {
  if (!iso) {
    return "—";
  }
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return "—";
  }
  let parts: Record<string, string>;
  try {
    parts = partsOf(date, display.timeZone, display.clock);
  } catch {
    parts = partsOf(date, "UTC", display.clock);
  }
  const clock = `${parts.hour}:${parts.minute}${preset === "time_seconds" ? `:${parts.second}` : ""}`;
  const time = display.clock === "h12" ? `${clock} ${parts.dayPeriod}` : clock;
  const day = `${parts.month} ${parts.day}, ${parts.year}`;
  if (preset === "date") {
    return day;
  }
  if (preset === "time" || preset === "time_seconds") {
    return time;
  }
  return `${day}, ${time}`;
}

function partsOf(date: Date, timeZone: string, clock: "h12" | "h24"): Record<string, string> {
  const out: Record<string, string> = {};
  for (const part of new Intl.DateTimeFormat("en-US", {
    timeZone,
    year: "numeric",
    month: "short",
    day: "numeric",
    hour: clock === "h12" ? "numeric" : "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hourCycle: clock === "h12" ? "h12" : "h23",
  }).formatToParts(date)) {
    out[part.type] = part.value;
  }
  if (out.dayPeriod) {
    out.dayPeriod = out.dayPeriod.toUpperCase();
  }
  return out;
}

type Translate = ReturnType<typeof import("../i18n").useT>;

/** `MydiaWeb.RelativeTime.from_now/2`: "5 minutes ago", "just now", "in 2 hours"; one unit, a month is 30 days. */
export function fromNow(
  t: Translate,
  iso: string | null | undefined,
  now: number = Date.now(),
): string {
  if (!iso) {
    return t("Never");
  }
  const diff = Math.trunc((new Date(iso).getTime() - now) / 1000);
  const minute = 60;
  const hour = 3600;
  const day = 86_400;
  const month = 30 * day;
  const year = 365 * day;
  if (diff > 0) {
    if (diff < minute) {
      return t.nt("in %{count} second", "in %{count} seconds", diff);
    }
    if (diff < hour) {
      return t.nt("in %{count} minute", "in %{count} minutes", Math.floor(diff / minute));
    }
    if (diff < day) {
      return t.nt("in %{count} hour", "in %{count} hours", Math.floor(diff / hour));
    }
    if (diff < month) {
      return t.nt("in %{count} day", "in %{count} days", Math.floor(diff / day));
    }
    if (diff < year) {
      return t.nt("in %{count} month", "in %{count} months", Math.floor(diff / month));
    }
    return t.nt("in %{count} year", "in %{count} years", Math.floor(diff / year));
  }
  const past = -diff;
  if (past < minute) {
    return t("just now");
  }
  if (past < hour) {
    return t.nt("%{count} minute ago", "%{count} minutes ago", Math.floor(past / minute));
  }
  if (past < day) {
    return t.nt("%{count} hour ago", "%{count} hours ago", Math.floor(past / hour));
  }
  if (past < month) {
    return t.nt("%{count} day ago", "%{count} days ago", Math.floor(past / day));
  }
  if (past < year) {
    return t.nt("%{count} month ago", "%{count} months ago", Math.floor(past / month));
  }
  return t.nt("%{count} year ago", "%{count} years ago", Math.floor(past / year));
}

/** `MydiaWeb.DateTimeFormat` `:datetime_full` (`%b %-d, %Y, %H:%M:%S %Z`). */
export function formatFull(iso: string | null | undefined, display: TimeDisplay): string {
  if (!iso) {
    return "—";
  }
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return "—";
  }
  const parts = (zone: string) => {
    const out: Record<string, string> = {};
    for (const part of new Intl.DateTimeFormat("en-US", {
      timeZone: zone,
      year: "numeric",
      month: "short",
      day: "numeric",
      hour: display.clock === "h12" ? "numeric" : "2-digit",
      minute: "2-digit",
      second: "2-digit",
      hourCycle: display.clock === "h12" ? "h12" : "h23",
      timeZoneName: "short",
    }).formatToParts(date)) {
      out[part.type] = part.value;
    }
    return out;
  };
  let p: Record<string, string>;
  try {
    p = parts(display.timeZone);
  } catch {
    p = parts("UTC");
  }
  const time = `${p.hour}:${p.minute}:${p.second}${display.clock === "h12" ? ` ${(p.dayPeriod ?? "").toUpperCase()}` : ""}`;
  return `${p.month} ${p.day}, ${p.year}, ${time} ${p.timeZoneName === "GMT" ? "UTC" : p.timeZoneName}`;
}
