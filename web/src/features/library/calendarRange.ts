/**
 * Pure date-range math for the calendar views (port of
 * `MydiaWeb.CalendarLive.Range`). Dates are ISO `YYYY-MM-DD` strings and all
 * arithmetic is on UTC midnights, so no browser zone or DST shift can move a
 * day. The caller passes `today` in, computed in the user's time zone.
 */
export type CalendarView = "agenda" | "week" | "month";
export type WeekStart = "monday" | "sunday";
export type Range = { from: string; to: string };

const DAY = 86_400_000;
const ISO = /^(\d{4})-(\d{2})-(\d{2})$/;

/** The ISO string as a UTC midnight, or `null` for anything that is not a real date. */
export function parseIso(value: string): Date | null {
  const m = ISO.exec(value);
  if (!m) {
    return null;
  }
  const d = new Date(Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3])));
  return toIso(d) === value ? d : null;
}

export function toIso(d: Date): string {
  const y = String(d.getUTCFullYear()).padStart(4, "0");
  return `${y}-${String(d.getUTCMonth() + 1).padStart(2, "0")}-${String(d.getUTCDate()).padStart(2, "0")}`;
}

const mustParse = (iso: string): Date => {
  const d = parseIso(iso);
  if (!d) {
    throw new RangeError(`invalid date: ${iso}`);
  }
  return d;
};

export function addDays(iso: string, days: number): string {
  return toIso(new Date(mustParse(iso).getTime() + days * DAY));
}

/** Monday = 1 .. Sunday = 7. */
export function isoWeekday(iso: string): number {
  return mustParse(iso).getUTCDay() || 7;
}

/** The first day of `iso`'s week. */
function beginningOfWeek(iso: string, weekStart: WeekStart): string {
  const offset = weekStart === "monday" ? isoWeekday(iso) - 1 : isoWeekday(iso) % 7;
  return addDays(iso, -offset);
}

const endOfWeek = (iso: string, weekStart: WeekStart) =>
  addDays(beginningOfWeek(iso, weekStart), 6);

const daysInMonth = (year: number, month: number) =>
  new Date(Date.UTC(year, month, 0)).getUTCDate();

export const beginningOfMonth = (iso: string) => `${iso.slice(0, 8)}01`;

export function endOfMonth(iso: string): string {
  const d = mustParse(iso);
  return toIso(
    new Date(
      Date.UTC(
        d.getUTCFullYear(),
        d.getUTCMonth(),
        daysInMonth(d.getUTCFullYear(), d.getUTCMonth() + 1),
      ),
    ),
  );
}

/** All the days from `from` to `to`, inclusive. */
export function eachDay(from: string, to: string): string[] {
  const out: string[] = [];
  for (let d = from; d <= to; d = addDays(d, 1)) {
    out.push(d);
  }
  return out;
}

/**
 * The visible grid for the month containing `iso`: padded out to whole weeks
 * (never a fully empty row), chunked by 7. Callers dim days outside `month`.
 */
export function monthGrid(iso: string, weekStart: WeekStart) {
  const from = beginningOfWeek(beginningOfMonth(iso), weekStart);
  const to = endOfWeek(endOfMonth(iso), weekStart);
  const days = eachDay(from, to);
  const weeks: string[][] = [];
  for (let i = 0; i < days.length; i += 7) {
    weeks.push(days.slice(i, i + 7));
  }
  return {
    range: { from, to },
    weeks,
    month: { year: Number(iso.slice(0, 4)), month: Number(iso.slice(5, 7)) },
  };
}

/** The date range a view shows: agenda `date..date+days-1`, a week, or a month padded to weeks. */
export function calendarRange(
  view: CalendarView,
  date: string,
  days: number,
  weekStart: WeekStart,
): Range {
  switch (view) {
    case "agenda":
      return { from: date, to: addDays(date, days - 1) };
    case "week":
      return { from: beginningOfWeek(date, weekStart), to: endOfWeek(date, weekStart) };
    case "month":
      return monthGrid(date, weekStart).range;
  }
}

/** Moves the focus date one step: agenda 14 days, week 7, month one calendar month (the day is clamped). */
export function step(view: CalendarView, date: string, direction: "prev" | "next"): string {
  const sign = direction === "next" ? 1 : -1;
  if (view === "agenda") {
    return addDays(date, sign * 14);
  }
  if (view === "week") {
    return addDays(date, sign * 7);
  }
  const d = mustParse(date);
  const index = d.getUTCFullYear() * 12 + d.getUTCMonth() + sign;
  const year = Math.floor(index / 12);
  const month = index % 12;
  const day = Math.min(d.getUTCDate(), daysInMonth(year, month + 1));
  return toIso(new Date(Date.UTC(year, month, day)));
}

/**
 * The first day of the week: an explicit `monday`/`sunday` wins; `auto`
 * follows the locale's `Intl.Locale` week info (Sunday only when it says 7),
 * falling back to Monday.
 */
export function resolveWeekStart(pref: unknown, locale: string): WeekStart {
  if (pref === "monday" || pref === "sunday") {
    return pref;
  }
  try {
    const l = new Intl.Locale(locale.replace("_", "-")) as Intl.Locale & {
      weekInfo?: { firstDay: number };
      getWeekInfo?: () => { firstDay: number };
    };
    const info = l.getWeekInfo?.() ?? l.weekInfo;
    return info?.firstDay === 7 ? "sunday" : "monday";
  } catch {
    return "monday";
  }
}

/** Today's date in `zone` (an IANA name), or in the browser's zone when it is unset or unknown. */
export function todayIn(zone: string | null | undefined, now: Date = new Date()): string {
  const parts = (timeZone?: string) => {
    const f = new Intl.DateTimeFormat("en-US", {
      timeZone,
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
    });
    const get = (type: string) => {
      const part = f.formatToParts(now).find((p) => p.type === type);
      if (!part) {
        throw new Error(`no ${type} in the formatted date`);
      }
      return part.value;
    };
    return `${get("year").padStart(4, "0")}-${get("month")}-${get("day")}`;
  };
  try {
    return parts(zone || undefined);
  } catch {
    return parts(undefined);
  }
}
