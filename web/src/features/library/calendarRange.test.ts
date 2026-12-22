import { expect, test } from "vitest";
import { calendarRange, monthGrid, resolveWeekStart, step } from "./calendarRange";

// 2026-12-15 is a Tuesday.
test("agenda_range_and_steps", () => {
  expect(calendarRange("agenda", "2026-12-15", 14, "monday")).toEqual({
    from: "2026-12-15",
    to: "2026-12-28",
  });
  expect(calendarRange("agenda", "2026-12-15", 56, "sunday")).toEqual({
    from: "2026-12-15",
    to: "2027-02-08",
  });
  expect(step("agenda", "2026-12-15", "next")).toBe("2026-12-29");
  expect(step("agenda", "2026-12-15", "prev")).toBe("2026-12-01");
  expect(step("week", "2026-12-15", "next")).toBe("2026-12-22");
  expect(step("week", "2026-12-15", "prev")).toBe("2026-12-08");
  expect(step("month", "2026-12-15", "next")).toBe("2027-01-15");
  expect(step("month", "2026-12-15", "prev")).toBe("2026-11-15");
  // The day is clamped: Jan 31 becomes Feb 28 (or 29).
  expect(step("month", "2027-01-31", "next")).toBe("2027-02-28");
  expect(step("month", "2028-01-31", "next")).toBe("2028-02-29");
  expect(step("month", "2027-03-31", "prev")).toBe("2027-02-28");
});

test("week_range_respects_week_start", () => {
  expect(calendarRange("week", "2026-12-15", 14, "monday")).toEqual({
    from: "2026-12-14",
    to: "2026-12-20",
  });
  expect(calendarRange("week", "2026-12-15", 14, "sunday")).toEqual({
    from: "2026-12-13",
    to: "2026-12-19",
  });
  // A Sunday belongs to the week that ends with it on a Monday start.
  expect(calendarRange("week", "2026-12-20", 14, "monday")).toEqual({
    from: "2026-12-14",
    to: "2026-12-20",
  });
  expect(calendarRange("week", "2026-12-20", 14, "sunday")).toEqual({
    from: "2026-12-20",
    to: "2026-12-26",
  });
});

test("month_range_pads_to_weeks", () => {
  expect(calendarRange("month", "2026-12-15", 14, "monday")).toEqual({
    from: "2026-11-30",
    to: "2027-01-03",
  });
  expect(calendarRange("month", "2026-12-15", 14, "sunday")).toEqual({
    from: "2026-11-29",
    to: "2027-01-02",
  });
  const grid = monthGrid("2026-12-15", "monday");
  expect(grid.weeks).toHaveLength(5);
  expect(grid.weeks.every((w) => w.length === 7)).toBe(true);
  expect(grid.month).toEqual({ year: 2026, month: 12 });
  // No fully empty row: February 2027 starts on a Monday and has 28 days.
  expect(calendarRange("month", "2027-02-10", 14, "monday")).toEqual({
    from: "2027-02-01",
    to: "2027-02-28",
  });
});

test("auto_week_start_follows_the_locale", () => {
  expect(resolveWeekStart("sunday", "en")).toBe("sunday");
  expect(resolveWeekStart("monday", "en")).toBe("monday");
  expect(resolveWeekStart("auto", "en-US")).toBe("sunday");
  expect(resolveWeekStart("auto", "pt_BR")).toBe("sunday");
  expect(resolveWeekStart(undefined, "es")).toBe("monday");
});
