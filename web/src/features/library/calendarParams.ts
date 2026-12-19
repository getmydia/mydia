import type { CalendarView } from "./calendarRange";
import { parseIso } from "./calendarRange";

export type CalendarType = "all" | "movie" | "tv_show";
export type CalendarParams = {
  view: CalendarView;
  /** `null`: today in the user's zone, which only the page knows. */
  date: string | null;
  type: CalendarType;
  monitored: boolean;
  days: number;
};

export const DAYS_STEP = 14;
export const DAYS_MAX = 56;

const VIEWS: CalendarView[] = ["agenda", "week", "month"];
const TYPES: CalendarType[] = ["all", "movie", "tv_show"];

/** A multiple of 14 between 14 and 56; anything else rounds down into range. */
function parseDays(v: unknown): number {
  const n = typeof v === "number" ? v : typeof v === "string" && /^\d+$/.test(v) ? Number(v) : NaN;
  if (!Number.isInteger(n)) {
    return DAYS_STEP;
  }
  return Math.min(Math.max(Math.floor(n / DAYS_STEP) * DAYS_STEP, DAYS_STEP), DAYS_MAX);
}

/** `CalendarLive.Index.parse_params/2`: bad or missing values fall back to defaults. */
export function parseCalendarParams(raw: Record<string, unknown>): CalendarParams {
  const view = VIEWS.find((v) => v === raw.view) ?? "agenda";
  const date = typeof raw.date === "string" && parseIso(raw.date) ? raw.date : null;
  const type = TYPES.find((t) => t === raw.type) ?? "all";
  const monitored =
    raw.monitored === "1" ||
    raw.monitored === 1 ||
    raw.monitored === "true" ||
    raw.monitored === true;
  return { view, date, type, monitored, days: parseDays(raw.days) };
}

/** The URL search for `p`, with values equal to their default left out (`/calendar` is the agenda for today). */
export function calendarSearch(p: CalendarParams, today: string): Record<string, string> {
  const out: Record<string, string> = {};
  if (p.view !== "agenda") {
    out.view = p.view;
  }
  if (p.date && p.date !== today) {
    out.date = p.date;
  }
  if (p.type !== "all") {
    out.type = p.type;
  }
  if (p.monitored) {
    out.monitored = "1";
  }
  if (p.days !== DAYS_STEP) {
    out.days = String(p.days);
  }
  return out;
}

export function calendarHref(p: CalendarParams, today: string): string {
  const q = new URLSearchParams(calendarSearch(p, today)).toString();
  return q ? `/calendar?${q}` : "/calendar";
}

/** The URL search as the router keeps it: only what the URL set, with default values dropped. */
export type CalendarSearch = {
  view?: string;
  date?: string;
  type?: string;
  monitored?: string;
  days?: string;
};

export function rawCalendarSearch(raw: Record<string, unknown>): CalendarSearch {
  return calendarSearch(parseCalendarParams(raw), "");
}
