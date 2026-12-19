import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { renderApp, stubApi } from "../../test/app";
import { base } from "./fixtures";

afterEach(() => vi.unstubAllGlobals());

const SHOW = "00000000-0000-4000-8000-00000000e201";
const EP = "00000000-0000-4000-8000-00000000e301";
const KEEP = "00000000-0000-4000-8000-00000000f001";

const overview = (over: Record<string, unknown> = {}) => ({
  enabled: true,
  last_run_at: null,
  bytes_due: 3 * 1024 ** 3,
  upcoming: [
    {
      media_item_id: SHOW,
      title: "Breaking Bad",
      unit: "season",
      season_number: 1,
      episode_id: null,
      episode_number: null,
      episode_ids: [EP],
      file_count: 7,
      bytes: 2 * 1024 ** 3,
      eligible_at: "2000-01-01T00:00:00Z",
    },
    {
      media_item_id: SHOW,
      title: "Breaking Bad",
      unit: "episode",
      season_number: 2,
      episode_id: EP,
      episode_number: 3,
      episode_ids: [EP],
      file_count: 1,
      bytes: 1024 ** 3,
      eligible_at: new Date(Date.now() + 2.5 * 86_400_000).toISOString(),
    },
  ],
  keeps: [
    {
      id: KEEP,
      media_item_id: SHOW,
      title: "Severance",
      season_number: null,
      episode_id: null,
      inserted_at: "2026-12-01T00:00:00Z",
    },
  ],
  ...over,
});

test("smart_space_lists_upcoming_and_keeps_a_season", async () => {
  const calls = stubApi(
    base("admin", {
      "GET /api/v1/collections/smart-space": { body: overview() },
      "POST /api/v1/collections/smart-space/keeps": { body: {} },
    }),
  );
  renderApp("/admin/smart-space");
  // The admin hub chrome (`admin_page`): the Administration heading, the tab nav and the description.
  expect(
    await screen.findByRole("heading", { level: 1, name: "Administration" }),
  ).toBeInTheDocument();
  expect(
    screen.getByText("Watched shows that will move to the trash, and the ones you keep"),
  ).toBeInTheDocument();
  expect(
    within(document.getElementById("admin-page-tabs")!).getByRole("link", { name: /Smart Space/ }),
  ).toHaveAttribute("href", "/admin/smart-space");
  const rows = within(await screen.findByRole("table"))
    .getAllByRole("row")
    .slice(1);
  expect(rows).toHaveLength(2);
  expect(rows[0]).toHaveTextContent("Season 1");
  expect(rows[0]).toHaveTextContent("next run");
  expect(rows[1]).toHaveTextContent("S02E03");
  expect(rows[1]).toHaveTextContent("in 3 days");
  expect(screen.getByText("never")).toBeInTheDocument();

  fireEvent.click(within(rows[0]!).getByRole("button", { name: "Keep" }));
  await waitFor(() => expect(calls.some((c) => c.method === "POST")).toBe(true));
  expect(calls.find((c) => c.method === "POST")!.body).toEqual({
    media_item_id: SHOW,
    unit: "season",
    season_number: 1,
    episode_id: null,
  });
});

test("smart_space_kept_tab_removes_a_keep", async () => {
  const calls = stubApi(
    base("admin", {
      "GET /api/v1/collections/smart-space": { body: overview() },
      [`DELETE /api/v1/collections/smart-space/keeps/${KEEP}`]: { status: 204 },
    }),
  );
  renderApp("/admin/smart-space?tab=kept");
  const table = await screen.findByRole("table");
  expect(within(table).getByText("Whole show")).toBeInTheDocument();
  fireEvent.click(within(table).getByRole("button", { name: "Remove" }));
  await waitFor(() => expect(calls.some((c) => c.method === "DELETE")).toBe(true));
});

test("smart_space_off_links_to_settings", async () => {
  stubApi(
    base("admin", {
      "GET /api/v1/collections/smart-space": {
        body: overview({ enabled: false, upcoming: [], keeps: [] }),
      },
    }),
  );
  renderApp("/admin/smart-space");
  expect(await screen.findByText("Smart Space is off.")).toBeInTheDocument();
  expect(screen.getByRole("link", { name: "Turn it on in Settings" })).toHaveAttribute(
    "href",
    "/admin/settings",
  );
});

test("smart_space_keep_failure_flashes", async () => {
  stubApi(
    base("admin", {
      "GET /api/v1/collections/smart-space": { body: overview() },
      "POST /api/v1/collections/smart-space/keeps": {
        status: 422,
        body: { error: { code: "invalid", message: "x" } },
      },
    }),
  );
  renderApp("/admin/smart-space");
  const rows = within(await screen.findByRole("table"))
    .getAllByRole("row")
    .slice(1);
  fireEvent.click(within(rows[1]!).getByRole("button", { name: "Keep" }));
  expect(await screen.findByText("Could not keep that.")).toBeInTheDocument();
});
