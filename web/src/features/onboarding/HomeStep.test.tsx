import { fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { available, defaultKeys } from "../library/homeLayout";
import { openWelcome, savedPrefs, stubServer } from "./testing";

beforeEach(() => {
  vi.spyOn(navigator, "languages", "get").mockReturnValue(["en"]);
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const speak = (...languages: string[]) =>
  vi.spyOn(navigator, "languages", "get").mockReturnValue(languages);
const next = () => fireEvent.click(screen.getByRole("button", { name: "Continue" }));
const player = () => screen.findByRole("heading", { name: "Watch anywhere" });
const regional = () => screen.getByRole("checkbox", { name: /In your country/ });
const country = () => screen.getByLabelText("Country");

async function open(options: Parameters<typeof stubServer>[0] = {}) {
  // The interface stays English whatever the browser's languages.
  const calls = stubServer({
    role: "user",
    ...options,
    prefs: { interface_language: "en", ...options.prefs },
  });
  openWelcome("home");
  await screen.findByRole("heading", { name: "Make it yours" });
  return calls;
}

test("guess_preselects_country_and_section", async () => {
  speak("pt-BR");
  const calls = await open();
  expect(country()).toHaveValue("BR");
  expect(regional()).toBeChecked();
  next();
  await player();
  const [body] = savedPrefs(calls) as { home_widgets: string[] }[];
  expect(body).toMatchObject({ discover_home_country: "BR" });
  expect(new Set(body?.home_widgets)).toEqual(new Set([...defaultKeys("user"), "regional"]));
});

test("picking_a_country_ticks_the_section_until_unticked", async () => {
  const calls = await open();
  expect(country()).toHaveValue("");
  expect(regional()).not.toBeChecked();
  fireEvent.change(country(), { target: { value: "CA" } });
  expect(regional()).toBeChecked();
  fireEvent.click(regional());
  next();
  await player();
  expect(savedPrefs(calls)).toEqual([{ discover_home_country: "CA" }]);
});

test("nothing_changed_saves_nothing", async () => {
  const calls = await open();
  next();
  await player();
  expect(savedPrefs(calls)).toEqual([]);
});

test("saved_choices_are_kept", async () => {
  speak("pt-BR");
  const calls = await open({
    prefs: { discover_home_country: "CA", home_widgets: ["recently_added", "hero"] },
  });
  expect(country()).toHaveValue("CA");
  expect(screen.getAllByRole("checkbox", { checked: true })).toHaveLength(2);
  expect(regional()).not.toBeChecked();
  next();
  await player();
  expect(savedPrefs(calls)).toEqual([]);
});

test("a_custom_order_survives_a_change", async () => {
  const calls = await open({ prefs: { home_widgets: ["recently_added", "hero"] } });
  fireEvent.click(screen.getByRole("checkbox", { name: /Library stats/ }));
  next();
  await player();
  expect(savedPrefs(calls)).toEqual([
    { home_widgets: ["recently_added", "hero", "library_stats"] },
  ]);
});

test.each(["guest", "admin"] as const)("sections_follow_the_role_%s", async (role) => {
  await open({ role });
  expect(screen.getAllByRole("checkbox")).toHaveLength(available(role).length);
});

test("only_guests_read_how_requests_work", async () => {
  await open({ role: "guest" });
  expect(screen.getByText(/An admin approves it/)).toBeInTheDocument();
});

test("a_user_does_not_read_how_requests_work", async () => {
  await open();
  await waitFor(() => expect(country()).toBeInTheDocument());
  expect(screen.queryByText(/An admin approves it/)).not.toBeInTheDocument();
});

test.each([
  ["predates_onboarding", undefined],
  ["finished_it_before", "done"],
])("no_guess_for_an_account_that_%s", async (_name, onboarding) => {
  speak("pt-BR");
  const calls = await open({ prefs: { onboarding } });
  expect(country()).toHaveValue("");
  expect(regional()).not.toBeChecked();
  next();
  await player();
  expect(savedPrefs(calls)).toEqual([]);
});
