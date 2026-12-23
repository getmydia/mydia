import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { renderApp, user } from "../../test/app";
import { savedPrefs, sent, stubServer } from "./testing";

afterEach(() => vi.unstubAllGlobals());

const LIBRARIES = "GET /api/v1/settings/library-paths";
const CLIENTS = "GET /api/v1/downloads/clients";
const INDEXERS = "GET /api/v1/indexers";
const TRACKERS = "GET /api/v1/indexers/cardigann/health";
const USERS = "GET /api/v1/accounts/users";
const health = { status: "healthy" };

type Routes = NonNullable<Parameters<typeof stubServer>[0]>["extra"] & object;

const NOTHING: Routes = {
  [LIBRARIES]: { body: [] },
  [CLIENTS]: { body: { data: [{ id: "c1", name: "Off", enabled: false, health }] } },
  [INDEXERS]: { body: { data: [{ id: "i1", name: "Off", enabled: false, health }] } },
  [TRACKERS]: { body: { enabled: 0, installed: 2, engine: "ok", trackers: [] } },
  [USERS]: { body: [user()] },
};
const EVERYTHING: Routes = {
  [LIBRARIES]: { body: [{ id: "l1", type: "movies", path: "/media/movies" }] },
  [CLIENTS]: { body: { data: [{ id: "c1", name: "Built-in", enabled: true, health }] } },
  [INDEXERS]: { body: { data: [{ id: "i1", name: "On", enabled: true, health }] } },
  [TRACKERS]: { body: { enabled: 1, installed: 2, engine: "ok", trackers: ["healthy"] } },
  [USERS]: { body: [user(), { ...user("user"), id: "u2" }] },
};

function open(extra: Routes, prefs: object = {}, role: Parameters<typeof user>[0] = "admin") {
  const calls = stubServer({ role, prefs: { onboarding: "done", ...prefs }, extra });
  renderApp("/");
  return calls;
}
const card = async () => {
  await screen.findByRole("heading", { name: "Finish setting up" });
  return document.getElementById("setup-checklist") as HTMLElement;
};
const ticked = (root: HTMLElement) =>
  [...root.querySelectorAll("[data-done='true']")].map((e) => e.id);
/** Home has asked and been answered, so a missing card is not just a slow one. */
const settled = async (calls: ReturnType<typeof open>) => {
  await waitFor(() => expect(sent(calls, "GET", "/api/v1/accounts/users")).toHaveLength(1));
  await new Promise((r) => setTimeout(r, 20));
};

test("nothing_is_ticked_on_an_empty_server", async () => {
  open(NOTHING);
  const root = await card();
  expect(ticked(root)).toEqual([]);
  const links = within(root)
    .getAllByRole("link")
    .map((a) => a.getAttribute("href"));
  expect(links).toEqual([
    "/admin/library-paths",
    "/admin/clients",
    "/admin/indexers",
    "/admin/users",
  ]);
});

test.each([
  ["setup-library", LIBRARIES],
  ["setup-client", CLIENTS],
  ["setup-indexer", INDEXERS],
  // A library tracker alone is an indexer too.
  ["setup-indexer", TRACKERS],
  ["setup-user", USERS],
])("%s_is_ticked_by_%s", async (id, route) => {
  open({ ...NOTHING, [route]: EVERYTHING[route]! });
  expect(ticked(await card())).toEqual([id]);
});

test("hidden_until_every_status_answers", async () => {
  const calls = open({
    ...NOTHING,
    [CLIENTS]: { stream: new ReadableStream<Uint8Array>({}) },
  });
  await settled(calls);
  expect(document.getElementById("setup-checklist")).toBeNull();
});

test("an_unreadable_status_says_so_and_keeps_the_card", async () => {
  open({ ...EVERYTHING, [CLIENTS]: { status: 500, body: {} } });
  const root = await card();
  expect(ticked(root)).toEqual(["setup-library", "setup-indexer", "setup-user"]);
  expect(within(root).getByText("Could not check")).toBeInTheDocument();
});

test("one_unreadable_indexer_source_does_not_hide_the_other", async () => {
  open({ ...NOTHING, [INDEXERS]: { status: 500, body: {} }, [TRACKERS]: EVERYTHING[TRACKERS]! });
  const root = await card();
  expect(ticked(root)).toEqual(["setup-indexer"]);
  expect(within(root).queryByText("Could not check")).not.toBeInTheDocument();
});

test("hidden_when_everything_is_done", async () => {
  const calls = open(EVERYTHING);
  await settled(calls);
  expect(document.getElementById("setup-checklist")).toBeNull();
});

test("dismissing_hides_it", async () => {
  const calls = open(NOTHING);
  const root = await card();
  fireEvent.click(within(root).getByRole("button", { name: "Dismiss" }));
  await waitFor(() => expect(document.getElementById("setup-checklist")).toBeNull());
  expect(savedPrefs(calls)).toEqual([{ setup_checklist_dismissed: true }]);
});

test.each([
  ["a_user", {}, "user"],
  ["an_older_admin", { onboarding: undefined }, "admin"],
  ["an_admin_who_dismissed_it", { setup_checklist_dismissed: true }, "admin"],
] as const)("not_shown_to_%s", async (_name, prefs, role) => {
  const calls = open(NOTHING, prefs, role);
  await screen.findByRole("heading", { name: "Welcome to Mydia" });
  await new Promise((r) => setTimeout(r, 50));
  expect(document.getElementById("setup-checklist")).toBeNull();
  expect(sent(calls, "GET", "/api/v1/accounts/users")).toHaveLength(0);
});
