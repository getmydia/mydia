import { expect, test } from "vitest";
import { formatDisplay, formatFull } from "./timeDisplay";

const at = "2026-01-02T03:04:05Z";

test("formats in the display's zone and clock, whatever the browser's zone is", () => {
  const h12 = { timeZone: "America/Toronto", clock: "h12" } as const;
  const h24 = { timeZone: "Asia/Tokyo", clock: "h24" } as const;
  expect(formatDisplay(at, "date", h12)).toBe("Jan 1, 2026");
  expect(formatDisplay(at, "time", h12)).toBe("10:04 PM");
  expect(formatDisplay(at, "time_seconds", h12)).toBe("10:04:05 PM");
  expect(formatDisplay(at, "datetime", h12)).toBe("Jan 1, 2026, 10:04 PM");
  expect(formatDisplay(at, "time_seconds", h24)).toBe("12:04:05");
  expect(formatFull(at, h12)).toBe("Jan 1, 2026, 10:04:05 PM EST");
  expect(formatDisplay(null, "datetime", h24)).toBe("—");
});
