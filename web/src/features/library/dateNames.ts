import type { useT } from "../../i18n";
import { isoWeekday, parseIso } from "./calendarRange";

type T = ReturnType<typeof useT>;

const MONTHS = [
  "January",
  "February",
  "March",
  "April",
  "May",
  "June",
  "July",
  "August",
  "September",
  "October",
  "November",
  "December",
] as const;
const MONTHS_SHORT = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
] as const;
const DAYS = [
  "Monday",
  "Tuesday",
  "Wednesday",
  "Thursday",
  "Friday",
  "Saturday",
  "Sunday",
] as const;
const DAYS_SHORT = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"] as const;

/** `names[index]`; the month and weekday indexes are always in range. */
function nameAt<N extends string>(names: readonly N[], index: number): N {
  const name = names[index];
  if (name === undefined) {
    throw new RangeError(`no name at index ${index}`);
  }
  return name;
}

/**
 * `Calendar.strftime/3` with `MydiaWeb.DateNames`' translated names, for the
 * directives the translatable patterns use: `%B %b %A %a %d %-d %Y`.
 */
function strftime(t: T, iso: string, pattern: string): string {
  const d = parseIso(iso);
  if (!d) {
    return iso;
  }
  const day = d.getUTCDate();
  return pattern.replace(/%(-?)([BbAadY])/g, (_m, flag: string, key: string) => {
    switch (key) {
      case "B":
        return t.pt("month", nameAt(MONTHS, d.getUTCMonth()));
      case "b":
        return t.pt("month abbreviation", nameAt(MONTHS_SHORT, d.getUTCMonth()));
      case "A":
        return t.pt("weekday", nameAt(DAYS, isoWeekday(iso) - 1));
      case "a":
        return t.pt("weekday abbreviation", nameAt(DAYS_SHORT, isoWeekday(iso) - 1));
      case "d":
        return flag ? String(day) : String(day).padStart(2, "0");
      default:
        return String(d.getUTCFullYear());
    }
  });
}

/** `October 2026`. */
export const monthYear = (t: T, iso: string) => strftime(t, iso, t.pt("date format", "%B %Y"));
/** `Saturday, October 24`. */
export const weekdayMonthDay = (t: T, iso: string) =>
  strftime(t, iso, t.pt("date format", "%A, %B %-d"));
/** `Oct 04, 2026`. */
export const shortDate = (t: T, iso: string) => strftime(t, iso, t.pt("date format", "%b %d, %Y"));
/** `Oct 4, 2026`. */
export const shortDateUnpadded = (t: T, iso: string) =>
  strftime(t, iso, t.pt("date format", "%b %-d, %Y"));
/** `Sat`. */
export const shortWeekday = (t: T, iso: string) => strftime(t, iso, "%a");

/** `S01E02` (a missing number is `00`). */
export function episodeCode(e: {
  season_number?: number | null;
  episode_number?: number | null;
}): string {
  const pad = (n: number | null | undefined) => String(n ?? 0).padStart(2, "0");
  return `S${pad(e.season_number)}E${pad(e.episode_number)}`;
}
