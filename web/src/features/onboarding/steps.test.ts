import { expect, test } from "vitest";
import { openStep, stepsFor } from "./steps";

test("steps_depend_on_role_libraries_and_player", () => {
  expect(
    stepsFor({ role: "admin", libraryCount: 0, qualityAnswered: false, playerEnabled: true }),
  ).toEqual(["look", "library", "quality", "home", "player"]);
  expect(
    stepsFor({ role: "admin", libraryCount: 1, qualityAnswered: true, playerEnabled: true }),
  ).toEqual(["look", "home", "player"]);
  for (const role of ["guest", "readonly", "user"] as const) {
    expect(
      stepsFor({ role, libraryCount: 0, qualityAnswered: false, playerEnabled: true }),
    ).toEqual(["look", "home", "player"]);
  }
});

test("a_step_whose_status_is_unknown_is_left_out", () => {
  expect(
    stepsFor({ role: "admin", libraryCount: null, qualityAnswered: null, playerEnabled: null }),
  ).toEqual(["look", "home"]);
  expect(
    stepsFor({ role: "guest", libraryCount: null, qualityAnswered: null, playerEnabled: false }),
  ).toEqual(["look", "home"]);
});

test("an_unknown_or_ineligible_step_opens_the_first", () => {
  expect(openStep(["look", "home"], "home")).toBe("home");
  expect(openStep(["look", "home"], "library")).toBe("look");
  expect(openStep(["look", "home"], "nope")).toBe("look");
  expect(openStep(["look", "home"], undefined)).toBe("look");
});
