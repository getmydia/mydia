import { useMe } from "../../app/auth";
import { getLocale } from "../../i18n";

/** `Mydia.TimeDisplay`: the zone and clock the web UI renders timestamps in. */
export type TimeDisplay = { timeZone: string; clock: "h12" | "h24" };

/**
 * SIMPLIFIED(small-admin): the instance zone (`TZ`) is not exposed to the SPA,
 * so a user without a `time_zone` preference sees UTC; a full port reads it
 * from the server config.
 */
export function useTimeDisplay(): TimeDisplay {
  const prefs = (useMe().data?.preferences ?? {}) as Record<string, unknown>;
  const zone =
    typeof prefs.time_zone === "string" && prefs.time_zone !== "" ? prefs.time_zone : "UTC";
  const format = typeof prefs.clock_format === "string" ? prefs.clock_format : "auto";
  const clock =
    format === "12" ? "h12" : format === "24" ? "h24" : getLocale() === "en" ? "h12" : "h24";
  return { timeZone: zone, clock };
}

export type Preset = "date" | "time" | "datetime";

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
  const time =
    display.clock === "h12"
      ? `${parts.hour}:${parts.minute} ${parts.dayPeriod}`
      : `${parts.hour}:${parts.minute}`;
  const day = `${parts.month} ${parts.day}, ${parts.year}`;
  if (preset === "date") {
    return day;
  }
  if (preset === "time") {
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
    hourCycle: clock === "h12" ? "h12" : "h23",
  }).formatToParts(date)) {
    out[part.type] = part.value;
  }
  if (out.dayPeriod) {
    out.dayPeriod = out.dayPeriod.toUpperCase();
  }
  return out;
}
