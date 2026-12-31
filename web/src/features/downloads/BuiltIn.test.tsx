import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";
import type { BuiltInPanelData, SeedingGoal, TorrentFile } from "./api";
import { buildTree, selectionState, toggle } from "./fileTree";
import { chipText, chipTitle, removalWarning } from "./seedingGoal";

afterEach(() => vi.unstubAllGlobals());

const el = (id: string) => document.getElementById(id);
const click = (id: string) => fireEvent.click(el(id)!);

const FIELDS: BuiltInPanelData["fields"] = (
  [
    ["enabled", "automatic", "MYDIA_TORRENT_ENABLED"],
    ["download_path", "/data/downloads", "MYDIA_TORRENT_DOWNLOAD_PATH"],
    ["min_free_space_gb", "5", "MYDIA_TORRENT_MIN_FREE_SPACE_GB"],
    ["priority", "10", "MYDIA_TORRENT_PRIORITY"],
    ["listen_port", "51413", "MYDIA_TORRENT_PORT"],
    ["through_vpn", "", "MYDIA_TORRENT_THROUGH_VPN"],
    ["download_limit_kib", "", "MYDIA_TORRENT_DOWNLOAD_LIMIT"],
    ["upload_limit_kib", "", "MYDIA_TORRENT_UPLOAD_LIMIT"],
    ["seed_ratio", "", "MYDIA_TORRENT_SEED_RATIO"],
    ["seed_time", "", "MYDIA_TORRENT_SEED_TIME"],
    ["seed_goal_action", "pause", "MYDIA_TORRENT_SEED_GOAL_ACTION"],
    ["state_path", "/data/rqbit", "MYDIA_TORRENT_STATE_PATH"],
    ["api_port", "3030", "MYDIA_TORRENT_API_PORT"],
  ] as const
).map(([name, value, env_var]) => ({ name, value, env_var, source: "default" }));

const OFF: BuiltInPanelData = {
  running: false,
  off_reason: "automatic",
  enable_locked: false,
  fields: FIELDS,
};
const RUNNING: BuiltInPanelData = {
  running: true,
  enable_locked: false,
  priority: 10,
  fields: FIELDS,
  status: {
    engine: { state: "running", restarts: 0 },
    port: { kind: "static", port: 51413 },
    low_disk: null,
    warnings: [],
  },
};

function clientsPage(panel: unknown, extra: Record<string, unknown> = {}) {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/downloads/clients": { body: { data: [] } },
    "GET /api/v1/downloads/built-in": { body: { data: panel } },
    ...extra,
  } as Parameters<typeof stubApi>[0]);
  renderApp("/admin/clients");
  return calls;
}

const saves = (calls: Call[]) =>
  calls
    .filter((call) => call.method === "PUT" && call.path === "/api/v1/downloads/built-in")
    .map((call) => call.body);

test("built_in_panel_turns_the_client_on", async () => {
  const calls = clientsPage(OFF, {
    "PUT /api/v1/downloads/built-in": { body: { saved: true, errors: {} } },
  });
  expect(await screen.findByText("Off: another download client is configured.")).toBeVisible();
  expect(el("built-in-state-badge")).toHaveTextContent("Off");
  expect(el("built-in-status")).toBeNull();
  click("built-in-enable");
  expect(await screen.findByText("Turning on the built-in torrent client")).toBeVisible();
  expect(saves(calls)).toEqual([{ values: { enabled: "true" } }]);
});

test("built_in_panel_says_when_it_could_not_be_turned_on", async () => {
  clientsPage(OFF, {
    "PUT /api/v1/downloads/built-in": {
      body: { saved: false, errors: { enabled: "is invalid" } },
    },
  });
  await screen.findByText("Built-in torrent client");
  click("built-in-enable");
  expect(await screen.findByText(/could not be turned on/)).toBeVisible();
});

test("built_in_panel_explains_why_the_client_is_off", async () => {
  clientsPage({
    ...OFF,
    enable_locked: true,
    off_reason: "tunneled_low_port",
    off_detail: "The ports must be 1024 or higher.",
  });
  expect(await screen.findByText("Off: The ports must be 1024 or higher.")).toBeVisible();
  expect(el("built-in-enable")).toBeNull();
});

test("built_in_panel_shows_the_engine_the_vpn_the_port_and_the_disk", async () => {
  clientsPage({
    ...RUNNING,
    vpn: { state: "connected", provider: "Mullvad", public_ip: "203.0.113.5" },
    status: {
      ...RUNNING.status,
      port: { kind: "forwarded", port: 41000, since: "2026-12-16T16:00:00Z" },
      low_disk: "The download volume is low on space.",
      warnings: ["MYDIA_TORRENT_PORT is ignored."],
    },
  });
  await waitFor(() => expect(el("built-in-status")).not.toBeNull());
  expect(el("built-in-state-badge")).toHaveTextContent("Running");
  expect(el("built-in-state-badge")).toHaveClass("badge-success");
  expect(el("built-in-priority")).toHaveTextContent("Priority 10");
  expect(el("built-in-vpn-experimental")).not.toBeNull();
  expect(el("built-in-vpn-state")).toHaveTextContent("Connectedvia Mullvad, public IP 203.0.113.5");
  expect(el("built-in-port-state")).toHaveTextContent("41000Forwarded since 4:00 PM");
  expect(el("built-in-low-disk")).toHaveTextContent("low on space");
  expect(el("built-in-warnings")).toHaveTextContent("MYDIA_TORRENT_PORT is ignored.");
  expect(el("built-in-restart")).toBeNull();
});

test("built_in_panel_restarts_a_crashed_engine", async () => {
  const calls = clientsPage(
    {
      ...RUNNING,
      status: {
        ...RUNNING.status,
        engine: { state: "crashed", restarts: 5, detail: "The torrent engine exited with code 1." },
        port: null,
      },
    },
    { "POST /api/v1/downloads/built-in/restart": { status: 204 } },
  );
  await waitFor(() => expect(el("built-in-restart")).not.toBeNull());
  expect(el("built-in-state-badge")).toHaveTextContent(/^Crashed$/);
  expect(el("built-in-engine-state")).toHaveTextContent(
    "Crashed after 5 restartsThe torrent engine exited with code 1.",
  );
  expect(el("built-in-port-state")).toHaveTextContent("Not set yet");
  click("built-in-restart");
  expect(await screen.findByText("Restarting the built-in torrent client")).toBeVisible();
  expect(calls.some((call) => call.path === "/api/v1/downloads/built-in/restart")).toBe(true);
});

test("built_in_panel_says_when_the_status_is_unavailable", async () => {
  clientsPage({ ...RUNNING, status: null });
  await waitFor(() => expect(el("built-in-status-unavailable")).not.toBeNull());
  expect(el("built-in-state-badge")).toHaveTextContent("Unknown");
});

test("built_in_panel_lists_and_deletes_the_leftovers", async () => {
  const GB = 1_073_741_824;
  const calls = clientsPage(RUNNING, {
    "GET /api/v1/downloads/built-in/leftovers": {
      body: {
        data: {
          path: "/data/downloads",
          torrents: [
            { id: "t1", title: "Heat 1995", size: 4 * GB, reclaimable: 4 * GB, must_seed: true },
            { id: "t2", title: "Ray Gunn", size: 2 * GB, reclaimable: 0, must_seed: false },
          ],
          files: [{ name: "Old Show", folder: true, size: 3 * GB, reclaimable: 3 * GB }],
        },
      },
    },
    "POST /api/v1/downloads/built-in/leftovers/delete": {
      body: { torrents: 1, files: 1, failed: [] },
    },
  });
  await waitFor(() => expect(el("built-in-leftovers")).not.toBeNull());
  click("built-in-leftovers");
  const heat = await screen.findByRole("checkbox", { name: /Heat 1995/ });
  // Nothing is chosen for the admin.
  expect(heat).not.toBeChecked();
  expect(el("leftovers-delete")).toBeDisabled();
  expect(screen.getByText("Hardlinked elsewhere, frees 0 B")).toBeVisible();
  fireEvent.click(screen.getByRole("checkbox", { name: /Old Show/ }));
  expect(el("leftovers-seeding-warning")).toBeNull();
  fireEvent.click(heat);
  expect(el("leftovers-seeding-warning")).toHaveTextContent("risks a hit-and-run");
  expect(el("leftovers-freed")).toHaveTextContent("Frees 7 GB");
  click("leftovers-delete");
  expect(await screen.findByText("Deleting 2 leftovers")).toBeVisible();
  expect(el("leftovers-modal")).toBeNull();
  expect(calls.find((call) => call.path.endsWith("/leftovers/delete"))?.body).toEqual({
    torrents: ["t1"],
    files: ["Old Show"],
  });
});

test("a_leftover_that_left_the_list_is_not_deleted", async () => {
  const torrent = (id: string) => ({
    id,
    title: `Torrent ${id}`,
    size: 1,
    reclaimable: 1,
    must_seed: id === "gone",
  });
  const path = "/dl";
  const body = { data: { path, torrents: [torrent("gone"), torrent("kept")], files: [] } };
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/downloads/clients": { body: { data: [] } },
    "GET /api/v1/downloads/built-in": { body: { data: RUNNING } },
    "GET /api/v1/downloads/built-in/leftovers": () => ({ body: structuredClone(body) }),
    "POST /api/v1/downloads/built-in/leftovers/delete": {
      body: { torrents: 1, files: 0, failed: [] },
    },
  });
  const { queryClient } = renderApp("/admin/clients");
  await waitFor(() => expect(el("built-in-leftovers")).not.toBeNull());
  click("built-in-leftovers");
  fireEvent.click(await screen.findByRole("checkbox", { name: /Torrent gone/ }));
  fireEvent.click(screen.getByRole("checkbox", { name: /Torrent kept/ }));
  body.data.torrents.shift();
  await queryClient.invalidateQueries();
  await waitFor(() => expect(screen.queryByText("Torrent gone")).toBeNull());
  expect(el("leftovers-seeding-warning")).toBeNull();
  click("leftovers-delete");
  await screen.findByText("Deleting 1 leftover");
  const sent = calls.find((call) => call.path.endsWith("/leftovers/delete"));
  expect(sent?.body).toEqual({ torrents: ["kept"], files: [] });
});

test("built_in_leftovers_say_why_files_are_not_listed", async () => {
  clientsPage(RUNNING, {
    "GET /api/v1/downloads/built-in/leftovers": {
      body: { data: { path: "/dl", torrents: [], files: [], shared_with: "qbit" } },
    },
  });
  await waitFor(() => expect(el("built-in-leftovers")).not.toBeNull());
  click("built-in-leftovers");
  await waitFor(() => expect(el("leftovers-shared")).toHaveTextContent("because qbit uses"));
  expect(el("leftovers-empty")).toBeNull();
});

test("built_in_form_sends_only_changes_and_shows_the_refused_fields", async () => {
  const fields = FIELDS.map((field) =>
    field.name === "listen_port"
      ? { ...field, value: "6000", source: "environment_variable" as const }
      : field,
  );
  const calls = clientsPage(
    { ...RUNNING, fields },
    {
      "PUT /api/v1/downloads/built-in": [
        { body: { saved: false, errors: { priority: "must be greater than or equal to 1" } } },
        { body: { saved: true, errors: {} } },
      ],
    },
  );
  await screen.findByText("Built-in torrent client");
  click("built-in-configure");
  expect(await screen.findByLabelText("Listen port")).toBeDisabled();
  expect(el("built-in-source-listen_port")).toHaveAttribute(
    "title",
    "Set by MYDIA_TORRENT_PORT; change it in the container environment.",
  );
  // Without a VPN there is nothing to route through.
  expect(el("built-in-through-vpn")).toBeNull();
  fireEvent.change(screen.getByLabelText("Priority"), { target: { value: "0" } });
  click("built-in-seed_goal_action-remove");
  click("built-in-settings-save");
  expect(await screen.findByText("must be greater than or equal to 1")).toBeVisible();
  fireEvent.change(screen.getByLabelText("Priority"), { target: { value: "1" } });
  expect(screen.queryByText("must be greater than or equal to 1")).toBeNull();
  click("built-in-settings-save");
  expect(
    await screen.findByText("Built-in torrent client settings saved. Applying them now."),
  ).toBeVisible();
  expect(el("built-in-settings-modal")).toBeNull();
  expect(saves(calls)).toEqual([
    { values: { priority: "0", seed_goal_action: "remove" } },
    { values: { priority: "1", seed_goal_action: "remove" } },
  ]);
});

test("built_in_form_confirms_taking_torrents_off_the_vpn", async () => {
  const ask = { body: { saved: false, errors: {}, confirm: { kind: "through_vpn_off" } } };
  const calls = clientsPage(
    { ...RUNNING, vpn: { state: "connecting" } },
    {
      "PUT /api/v1/downloads/built-in": [ask, ask, { body: { saved: true, errors: {} } }],
    },
  );
  await waitFor(() => expect(el("built-in-vpn-state")).toHaveTextContent("Connecting"));
  click("built-in-configure");
  await waitFor(() => expect(el("built-in-through-vpn")).toBeChecked());
  expect(el("built-in-vpn-link")).toHaveAttribute("href", "/admin/settings#vpn-settings-row");
  click("built-in-through-vpn");
  click("built-in-settings-save");
  await waitFor(() => expect(el("built-in-confirm-through-vpn-off")).not.toBeNull());
  expect(el("built-in-settings-save")).toHaveTextContent("Stop routing through the VPN and save");
  // Any further change takes the confirmation back.
  fireEvent.change(screen.getByLabelText("Priority"), { target: { value: "3" } });
  expect(el("built-in-confirm-through-vpn-off")).toBeNull();
  click("built-in-settings-save");
  await waitFor(() => expect(el("built-in-confirm-through-vpn-off")).not.toBeNull());
  click("built-in-settings-save");
  await waitFor(() => expect(el("built-in-settings-modal")).toBeNull());
  const values = { through_vpn: "false", priority: "3" };
  expect(saves(calls)).toEqual([
    { values: { through_vpn: "false" } },
    { values },
    { values, confirmed: "through_vpn_off" },
  ]);
});

test("built_in_form_confirms_turning_off_with_downloads_in_progress", async () => {
  clientsPage(RUNNING, {
    "PUT /api/v1/downloads/built-in": {
      body: { saved: false, errors: {}, confirm: { kind: "disable", count: 2 } },
    },
  });
  await screen.findByText("Built-in torrent client");
  click("built-in-configure");
  await screen.findByLabelText("Priority");
  click("built-in-enabled-false");
  click("built-in-settings-save");
  await waitFor(() =>
    expect(el("built-in-confirm-disable")).toHaveTextContent("stops 2 downloads"),
  );
  expect(el("built-in-settings-save")).toHaveTextContent("Turn off and save");
});

// ── The downloads page ──────────────────────────────────────────────────────

const ID = "00000000-0000-4000-8000-0000000000d1";
const GOAL: SeedingGoal = {
  tracker: "Tracker",
  private: true,
  required_ratio: 1,
  required_seed_time: 259_200,
  target_ratio: null,
  target_seed_time: null,
  ratio: 0.42,
  seeding_time: 86_400,
  target_seeding_time: 86_400,
  target_met: true,
  met: false,
};
const FILES: TorrentFile[] = [
  { index: 0, path: "Show/S01/E10.mkv", size: 1024, downloaded: 512, included: true },
  { index: 1, path: "Show/S01/E2.mkv", size: 1024, downloaded: 0, included: true },
  { index: 2, path: "Show/info.nfo", size: 1024, downloaded: 0, included: false },
];

function downloadsPage(extra: Record<string, unknown> = {}) {
  const row = {
    id: ID,
    title: "Show.S01.1080p",
    status: "downloading",
    progress: 50,
    size: 4096,
    downloaded: 2048,
    uploaded: 0,
    ratio: 0,
    download_client: "Built-in",
    metadata: {},
    in_client: true,
    inserted_at: "2026-12-16T10:00:00Z",
    updated_at: "2026-12-16T10:00:00Z",
    seeding_goal: GOAL,
  };
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/downloads/": { body: { data: [row] } },
    ...extra,
  } as Parameters<typeof stubApi>[0]);
  renderApp("/downloads");
  return calls;
}

test("downloads_page_shows_low_disk_and_the_seeding_goal", async () => {
  downloadsPage({
    "GET /api/v1/downloads/built-in/disk": { body: { data: { low_disk: "Low on space." } } },
  });
  await waitFor(() => expect(el("downloads-low-disk")).toHaveTextContent("Low on space."));
  await waitFor(() =>
    expect(el(`download-seeding-${ID}`)).toHaveTextContent("0.42 / 1.0 · 1d / 3d"),
  );
  fireEvent.click(within(el(`download-${ID}`)!).getAllByRole("button", { name: /cancel/i })[0]);
  await waitFor(() =>
    expect(el("remove-confirm-warning")).toHaveTextContent(
      "Tracker requires a ratio of 1.0 or 3d of seeding. This download is at a ratio of 0.42 after 1d of seeding. Removing it now risks a hit-and-run.",
    ),
  );
});

async function openFiles() {
  await waitFor(() => expect(el(`download-${ID}`)).not.toBeNull());
  fireEvent.click(within(el(`download-${ID}`)!).getByRole("button", { name: "Details" }));
}

test("files_panel_chooses_files_until_the_import", async () => {
  const path = `/api/v1/downloads/${ID}/files`;
  const calls = downloadsPage({
    [`GET ${path}`]: { body: { data: { editable: true, files: FILES } } },
    [`PUT ${path}`]: [
      { status: 422, body: { error: "no video" } },
      { status: 409, body: { error: "imported" } },
    ],
  });
  await openFiles();
  await waitFor(() => expect(el("download-files-tree")).not.toBeNull());
  const all = el("download-files-tree-all") as HTMLInputElement;
  expect(all.indeterminate).toBe(true);
  expect(el("download-files-unsaved")).toBeNull();
  const names = [...el("download-files-tree")!.querySelectorAll("span.break-all")];
  expect(names.map((name) => name.textContent)).toEqual([
    "Show",
    "S01",
    "E2.mkv",
    "E10.mkv",
    "info.nfo",
  ]);

  click("download-files-tree-folder-Show/S01");
  expect(el("download-files-unsaved")).not.toBeNull();
  click("download-files-save");
  expect(await screen.findByText("Keep at least one video file.")).toBeVisible();
  click("download-files-tree-file-1");
  click("download-files-save");
  expect(await screen.findByText("This download was already imported.")).toBeVisible();
  expect(el("download-files-save")).toBeNull();
  expect(all).toBeDisabled();
  expect(calls.filter((call) => call.method === "PUT").map((call) => call.body)).toEqual([
    { indexes: [] },
    { indexes: [1] },
  ]);
});

test("files_panel_offers_refresh_and_hides_for_other_clients", async () => {
  const path = `/api/v1/downloads/${ID}/files`;
  downloadsPage({
    [`GET ${path}`]: [
      { status: 502, body: { error: "unreachable" } },
      { status: 409, body: { error: "unsupported" } },
    ],
  });
  await openFiles();
  expect(await screen.findByText("The file list is not available yet.")).toBeVisible();
  click("download-files-refresh");
  await waitFor(() => expect(el("download-files-panel")).toBeNull());
});

// ── Pure helpers ────────────────────────────────────────────────────────────

test("file_tree_uses_the_single_top_folder_as_its_root", () => {
  const root = buildTree(FILES);
  expect([root.path, root.children.map((child) => child.name)]).toEqual([
    "Show",
    ["S01", "info.nfo"],
  ]);
  expect(buildTree([...FILES, { ...FILES[2], index: 3, path: "a.txt" }]).path).toBe("");
});

test("toggling_files_selects_all_unless_all_are_selected", () => {
  const some = new Set([0]);
  const all = toggle(some, FILES);
  expect(selectionState(FILES, some)).toBe("partial");
  expect([...all].sort()).toEqual([0, 1, 2]);
  expect(selectionState(FILES, toggle(all, FILES))).toBe("none");
});

test("seeding_goal_texts_match_elixir", () => {
  // Only %{...} interpolation matters here.
  const t = ((id: string, vars: Record<string, unknown> = {}) =>
    id.replace(/%\{(\w+)\}/g, (_, name) => String(vars[name]))) as unknown as Parameters<
    typeof chipText
  >[0];
  const target: SeedingGoal = {
    ...GOAL,
    tracker: null,
    private: null,
    required_ratio: null,
    required_seed_time: null,
    target_ratio: 2.5,
    target_seed_time: 5461,
    target_seeding_time: null,
    ratio: 0.999,
    target_met: false,
  };
  expect(chipText(t, target)).toBe("target 0.99 / 2.5 · ? / 1h 31m 1s");
  expect(chipTitle(t, target)).toBe("Kept in the download client until the seeding target is met");
  expect(removalWarning(t, target)).toBe(
    "The seeding target of a ratio of 2.5 or 1h 31m 1s of seeding is not yet reached. This download is at a ratio of 0.99 after 1d of seeding. Removing it now risks a hit-and-run.",
  );
  const unknown: SeedingGoal = {
    ...GOAL,
    required_ratio: null,
    required_seed_time: null,
    ratio: null,
    seeding_time: null,
  };
  expect(chipText(t, unknown)).toBe("Private, kept seeding");
  expect(removalWarning(t, unknown)).toBe(
    "Tracker is a private tracker and its seeding rules are unknown. Mydia cannot read this download's ratio or seed time right now. Removing it now risks a hit-and-run.",
  );
  const met = { ...GOAL, met: true };
  expect(chipText(t, met)).toBe("Seeding goal met");
  expect(chipTitle(t, met)).toBe("Tracker's seeding goal is met");
  expect(removalWarning(t, met)).toBeNull();
});
