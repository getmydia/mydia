import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** The `AdminRow` whose title names `name`. */
function rowOf(name: string): HTMLElement {
  const title = screen.getByText(name, { selector: ".font-semibold" });
  return title.closest('[id^="media-server-"]') as HTMLElement;
}
const findRow = async (name: string) => {
  await screen.findByText(name, { selector: ".font-semibold" });
  return rowOf(name);
};

const SERVER_ID = "00000000-0000-4000-8000-0000000000a1";
const RUNTIME_ID = "runtime::media_server::Declared";
const ALICE = {
  ...user(),
  username: "alice",
  email: "alice@example.com",
  display_name: "Alice",
  restrictions: {},
  passkey_count: 0,
};
const BOB = {
  ...ALICE,
  id: "00000000-0000-4000-8000-000000000002",
  username: "bob",
  email: "bob@example.com",
  role: "user",
  has_totp: false,
};

const server = (over: Record<string, unknown> = {}) => ({
  id: SERVER_ID,
  name: "Living Room",
  type: "jellyfin",
  enabled: true,
  url: "http://192.168.1.10:8096",
  token: "secret-token",
  connection_settings: {
    sync_watched: true,
    sync_watched_direction: "bidirectional",
    last_watched_sync_at: "2026-12-15T10:00:00Z",
    plex_links_seeded_at: "2026-12-01T00:00:00Z",
  },
  connections: [],
  machine_identifier: null,
  server_access_token: null,
  last_auth_error: null,
  last_auth_error_at: null,
  connections_refreshed_at: null,
  updated_by_id: null,
  inserted_at: "2026-12-01T00:00:00Z",
  updated_at: "2026-12-01T00:00:00Z",
  read_only: false,
  ...over,
});

const runtimeServer = (over: Record<string, unknown> = {}) =>
  server({
    id: RUNTIME_ID,
    name: "Declared",
    url: "http://declared:8096",
    read_only: true,
    connection_settings: { sync_watched: true },
    ...over,
  });

const healthy = { status: "healthy", checked_at: "2026-12-15T10:00:00Z", details: {}, error: null };
const unhealthy = {
  status: "unhealthy",
  checked_at: "2026-12-15T10:00:00Z",
  details: {},
  error: "Server unreachable: connection refused",
};

const link = (over: Record<string, unknown> = {}) => ({
  id: "00000000-0000-4000-8000-0000000000l1",
  media_server_config_id: SERVER_ID,
  user_id: ALICE.id,
  remote_user_id: "remote-1",
  remote_username: "alice-remote",
  access_token: "link-token",
  enabled: true,
  inserted_at: "2026-12-01T00:00:00Z",
  updated_at: "2026-12-01T00:00:00Z",
  ...over,
});

const syncRun = (over: Record<string, unknown> = {}) => ({
  id: "00000000-0000-4000-8000-0000000000r1",
  provider: "jellyfin",
  provider_instance_id: SERVER_ID,
  user_id: null,
  direction: "bidirectional",
  status: "ok",
  skip_reason: null,
  started_at: "2026-12-15T09:55:00Z",
  finished_at: "2026-12-15T09:56:00Z",
  counts: { imported: 3, exported: 1 },
  error: null,
  inserted_at: "2026-12-15T09:55:00Z",
  updated_at: "2026-12-15T09:56:00Z",
  ...over,
});

const watchStatus = (over: Record<string, unknown> = {}) => ({
  config_id: SERVER_ID,
  provider: "jellyfin",
  enabled: true,
  sync_watched: true,
  direction: "export",
  link_count: 1,
  seeded: true,
  last_synced_at: "2026-12-15T10:00:00Z",
  last_mapping_refresh_at: "2026-12-15T09:00:00Z",
  last_run: syncRun(),
  health: healthy,
  ...over,
});

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/media-servers/configs": { body: [server()] },
    "GET /api/v1/media-servers/health": { body: { [SERVER_ID]: healthy } },
    "GET /api/v1/media-servers/sync-runs": { body: [syncRun()] },
    "GET /api/v1/plugins/media-servers": {
      body: { plugins: [], instances: [], legacy_declarations: [] },
    },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("renders_servers_with_type_health_watched_sync_and_last_run", async () => {
  const failing = server({
    id: "00000000-0000-4000-8000-0000000000a2",
    name: "Bedroom",
    enabled: false,
  });
  stubApi(
    base({
      "GET /api/v1/media-servers/configs": { body: [server(), failing, runtimeServer()] },
      "GET /api/v1/media-servers/health": {
        body: {
          [SERVER_ID]: healthy,
          [failing.id]: unhealthy,
          [RUNTIME_ID]: { status: "unknown", details: {} },
        },
      },
      "GET /api/v1/media-servers/sync-runs": {
        body: [syncRun({ status: "skipped", skip_reason: "no_user_mapping", counts: {} })],
      },
    }),
  );
  renderApp("/admin/media-servers");
  expect(
    await screen.findByRole("heading", { level: 1, name: "Configuration" }),
  ).toBeInTheDocument();

  const living = await findRow("Living Room");
  expect(within(living).getByText("Jellyfin")).toBeInTheDocument();
  expect(within(living).getByText("Active")).toHaveClass("badge-success");
  expect(within(living).getByText("Healthy")).toHaveClass("badge-success");
  expect(within(living).getByText(/^Watched sync enabled/)).toBeInTheDocument();
  expect(within(living).getByText("No users linked yet")).toBeInTheDocument();
  expect(within(living).getByRole("button", { name: "Sync now" })).toBeEnabled();

  const bedroom = rowOf("Bedroom");
  expect(within(bedroom).getByText("Inactive")).toHaveClass("badge-ghost");
  expect(within(bedroom).getByText("Unhealthy")).toHaveClass("badge-error");
  expect(within(bedroom).getByText("Server unreachable: connection refused")).toBeInTheDocument();

  const declared = rowOf("Declared");
  expect(within(declared).getByText("ENV")).toBeInTheDocument();
  expect(
    within(declared).getByText("Configured via environment variables, read-only"),
  ).toBeInTheDocument();
  expect(within(declared).getByText("Unknown")).toBeInTheDocument();
  expect(within(declared).getByRole("button", { name: "Edit" })).toBeDisabled();
  expect(within(declared).getByRole("button", { name: "Delete" })).toBeDisabled();
  expect(within(declared).getByRole("button", { name: "Accounts" })).toBeDisabled();
  expect(
    within(declared).getByRole("button", { name: "Edit" }).closest("[data-tip]"),
  ).toHaveAttribute("data-tip", "Configured via environment variables (read-only)");
});

test("empty_state_offers_connect_cta_and_opens_create_modal", async () => {
  stubApi(
    base({
      "GET /api/v1/media-servers/configs": { body: [] },
      "GET /api/v1/media-servers/health": { body: {} },
      "GET /api/v1/media-servers/sync-runs": { body: [] },
    }),
  );
  renderApp("/admin/media-servers");
  expect(await screen.findByText("No media servers connected")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Connect a server" }));
  expect(screen.getByRole("dialog", { name: "Add Media Server" })).toBeInTheDocument();
});

test("error_state_when_configs_fail_to_load", async () => {
  stubApi(
    base({
      "GET /api/v1/media-servers/configs": {
        status: 500,
        body: { error: { code: "internal", message: "boom" } },
      },
    }),
  );
  renderApp("/admin/media-servers");
  expect(await screen.findByRole("alert")).toHaveTextContent("An error occurred");
});

test("creates_server_with_connection_settings_and_flashes_success", async () => {
  let created = false;
  const calls = stubApi(
    base({
      "GET /api/v1/media-servers/configs": () => ({
        body: created
          ? [server({ id: "00000000-0000-4000-8000-0000000000a9", name: "Office" })]
          : [],
      }),
      "POST /api/v1/media-servers/configs": () => {
        created = true;
        return {
          status: 201,
          body: server({ id: "00000000-0000-4000-8000-0000000000a9", name: "Office" }),
        };
      },
    }),
  );
  renderApp("/admin/media-servers");
  fireEvent.click(await screen.findByRole("button", { name: "Add server" }));
  fireEvent.click(screen.getByRole("button", { name: "Jellyfin" }));

  const dialog = screen.getByRole("dialog", { name: "Add Media Server" });
  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "Office" } });
  fireEvent.change(within(dialog).getByLabelText("Server URL"), {
    target: { value: "http://office:8096" },
  });
  fireEvent.change(within(dialog).getByLabelText("API Token"), {
    target: { value: "office-token" },
  });
  fireEvent.click(within(dialog).getByRole("checkbox", { name: "Enable watched sync" }));
  fireEvent.change(within(dialog).getByLabelText("Sync Direction"), {
    target: { value: "import" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Add Server" }));

  expect(await screen.findByText("Media server saved successfully")).toBeInTheDocument();
  const post = calls.find((c) => c.method === "POST" && c.path === "/api/v1/media-servers/configs");
  expect(post?.body).toEqual({
    name: "Office",
    type: "jellyfin",
    url: "http://office:8096",
    token: "office-token",
    enabled: true,
    connection_settings: { sync_watched: true, sync_watched_direction: "import" },
  });
  await waitFor(() =>
    expect(screen.queryByRole("dialog", { name: "Add Media Server" })).not.toBeInTheDocument(),
  );
  expect(await findRow("Office")).toBeInTheDocument();
});

test("create_modal_requires_name_url_and_token", async () => {
  stubApi(base());
  renderApp("/admin/media-servers");
  fireEvent.click(await screen.findByRole("button", { name: "Add server" }));
  fireEvent.click(screen.getByRole("button", { name: "Jellyfin" }));
  const dialog = screen.getByRole("dialog", { name: "Add Media Server" });
  fireEvent.click(within(dialog).getByRole("button", { name: "Add Server" }));
  expect(within(dialog).getByRole("alert")).toHaveTextContent("Name, URL and token are required.");
});

test("edits_server_tests_connection_and_preserves_settings", async () => {
  const calls = stubApi(
    base({
      "PATCH /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1": {
        body: server({ name: "Cinema", url: "http://cinema:8096" }),
      },
      "POST /api/v1/media-servers/configs/test": { body: healthy },
    }),
  );
  renderApp("/admin/media-servers");
  const article = await findRow("Living Room");
  fireEvent.click(within(article).getByRole("button", { name: "Edit" }));

  const dialog = screen.getByRole("dialog", { name: "Edit Media Server" });
  expect(within(dialog).getByLabelText("Name")).toHaveValue("Living Room");
  expect(within(dialog).getByLabelText("Server URL")).toHaveValue("http://192.168.1.10:8096");
  fireEvent.change(within(dialog).getByLabelText("Name"), { target: { value: "Cinema" } });
  fireEvent.change(within(dialog).getByLabelText("Server URL"), {
    target: { value: "http://cinema:8096" },
  });

  fireEvent.click(within(dialog).getByRole("button", { name: "Test Connection" }));
  expect(await within(dialog).findByText("Connection successful!")).toBeInTheDocument();
  const testCall = calls.find(
    (c) => c.method === "POST" && c.path === "/api/v1/media-servers/configs/test",
  );
  expect(testCall?.body).toMatchObject({
    name: "Cinema",
    type: "jellyfin",
    url: "http://cinema:8096",
    token: "secret-token",
  });

  fireEvent.click(within(dialog).getByRole("button", { name: "Save Changes" }));
  expect(await screen.findByText("Media server saved successfully")).toBeInTheDocument();
  const patch = calls.find((c) => c.method === "PATCH");
  expect(patch?.body).toEqual({
    name: "Cinema",
    type: "jellyfin",
    url: "http://cinema:8096",
    token: "secret-token",
    enabled: true,
    connection_settings: {
      sync_watched: true,
      sync_watched_direction: "bidirectional",
      last_watched_sync_at: "2026-12-15T10:00:00Z",
      plex_links_seeded_at: "2026-12-01T00:00:00Z",
    },
  });
});

test("row_test_connection_reports_success_and_failure", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/test": [
        { body: healthy },
        { body: unhealthy },
      ],
    }),
  );
  renderApp("/admin/media-servers");
  const article = await findRow("Living Room");
  fireEvent.click(within(article).getByRole("button", { name: "Test" }));
  expect(await screen.findByText("Connection to Living Room successful!")).toBeInTheDocument();
  fireEvent.click(within(article).getByRole("button", { name: "Test" }));
  expect(
    await screen.findByText("Connection failed: Server unreachable: connection refused"),
  ).toBeInTheDocument();
  await waitFor(() =>
    expect(calls.filter((c) => c.path.endsWith("/test")).length).toBeGreaterThanOrEqual(2),
  );
});

test("deletes_server_after_confirmation_and_shows_api_refusal", async () => {
  let deleted = false;
  const calls = stubApi(
    base({
      "GET /api/v1/media-servers/configs": () => ({
        body: deleted ? [] : [server()],
      }),
      "DELETE /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1": [
        {
          status: 403,
          body: {
            error: {
              code: "forbidden",
              message: "Server is configured through env and is read-only",
            },
          },
        },
        () => {
          deleted = true;
          return { status: 204 };
        },
      ],
    }),
  );
  const confirm = vi.spyOn(window, "confirm").mockReturnValueOnce(false).mockReturnValue(true);
  renderApp("/admin/media-servers");
  const article = await findRow("Living Room");
  fireEvent.click(within(article).getByRole("button", { name: "Delete" }));
  expect(confirm).toHaveBeenCalledWith("Are you sure you want to delete this media server?");
  expect(calls.some((c) => c.method === "DELETE")).toBe(false);

  fireEvent.click(within(article).getByRole("button", { name: "Delete" }));
  expect(
    await screen.findByText("Server is configured through env and is read-only"),
  ).toBeInTheDocument();

  fireEvent.click(within(article).getByRole("button", { name: "Delete" }));
  expect(await screen.findByText("Media server deleted successfully")).toBeInTheDocument();
  expect(calls.filter((c) => c.method === "DELETE").length).toBe(2);
  await waitFor(() =>
    expect(
      screen.queryByText("Living Room", { selector: ".font-semibold" }),
    ).not.toBeInTheDocument(),
  );
});

test("accounts_modal_maps_remote_accounts_and_toggles_triggers_watch_sync", async () => {
  const accounts = [
    { id: "remote-1", name: "alice", label: "alice", admin: false },
    { id: "remote-2", name: "Other", label: "Other", admin: true },
  ];
  const calls = stubApi(
    base({
      "GET /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/links": {
        body: [link()],
      },
      "GET /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/accounts": {
        body: accounts,
      },
      "GET /api/v1/accounts/users": { body: [ALICE, BOB] },
      "GET /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/watch-sync": {
        body: watchStatus(),
      },
      "PUT /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/mapping": {
        body: [
          link(),
          link({
            id: "00000000-0000-4000-8000-0000000000l2",
            user_id: BOB.id,
            remote_user_id: "remote-2",
            remote_username: "Other",
          }),
        ],
      },
      "PATCH /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1": {
        body: server({
          connection_settings: {
            sync_watched: false,
            sync_watched_direction: "bidirectional",
            last_watched_sync_at: "2026-12-15T10:00:00Z",
            plex_links_seeded_at: "2026-12-01T00:00:00Z",
          },
        }),
      },
      "POST /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/watch-sync/trigger":
        {
          status: 202,
          body: { queued: true, job_id: 12 },
        },
    }),
  );
  renderApp("/admin/media-servers");
  const article = await findRow("Living Room");
  fireEvent.click(within(article).getByRole("button", { name: /^Accounts/ }));

  const dialog = screen.getByRole("dialog", { name: "Jellyfin accounts" });
  const aliceSelect = await within(dialog).findByLabelText("Mydia user alice");
  expect(aliceSelect).toHaveValue(ALICE.id);
  const otherSelect = within(dialog).getByLabelText("Mydia user Other");
  expect(otherSelect).toHaveValue("");
  fireEvent.change(otherSelect, { target: { value: BOB.id } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save links" }));

  expect(
    await within(dialog).findByText("Linked 2 accounts on Living Room. Watched sync queued."),
  ).toBeInTheDocument();
  const put = calls.find((c) => c.method === "PUT");
  expect(put?.body).toEqual({ mapping: { "remote-1": ALICE.id, "remote-2": BOB.id } });

  const toggle = within(dialog).getByRole("checkbox", { name: "Enable watched sync" });
  expect(toggle).toBeChecked();
  fireEvent.click(toggle);
  await waitFor(() => {
    const patch = calls.find((c) => c.method === "PATCH");
    expect(patch?.body).toMatchObject({
      connection_settings: {
        sync_watched: false,
        sync_watched_direction: "bidirectional",
        plex_links_seeded_at: "2026-12-01T00:00:00Z",
      },
    });
  });

  fireEvent.click(within(dialog).getByRole("button", { name: "Trigger watched sync" }));
  expect(
    await within(dialog).findByText("Watched sync queued for Living Room"),
  ).toBeInTheDocument();
  expect(calls.some((c) => c.path.endsWith("/watch-sync/trigger") && c.method === "POST")).toBe(
    true,
  );
});

test("user_links_crud_sends_expected_payloads", async () => {
  let current = [link()];
  const calls = stubApi(
    base({
      "GET /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/links": () => ({
        body: current,
      }),
      "GET /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/accounts": {
        body: [],
      },
      "GET /api/v1/accounts/users": { body: [ALICE, BOB] },
      "GET /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/watch-sync": {
        body: watchStatus(),
      },
      "POST /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/links": () => {
        const created = link({
          id: "00000000-0000-4000-8000-0000000000l2",
          user_id: BOB.id,
          remote_user_id: "remote-2",
          remote_username: "Bob",
          access_token: "bob-token",
        });
        current = [...current, created];
        return { status: 201, body: created };
      },
      "PATCH /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/links/00000000-0000-4000-8000-0000000000l1":
        {
          body: link({ remote_username: "alice-renamed" }),
        },
      "DELETE /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/links/00000000-0000-4000-8000-0000000000l1":
        () => {
          current = [];
          return { status: 204 };
        },
    }),
  );
  renderApp("/admin/media-servers");
  const article = await findRow("Living Room");
  fireEvent.click(within(article).getByRole("button", { name: /^Accounts/ }));
  const dialog = screen.getByRole("dialog", { name: "Jellyfin accounts" });

  expect(await within(dialog).findByText("alice-remote")).toBeInTheDocument();
  expect(await within(dialog).findByText("Alice", { selector: "td" })).toBeInTheDocument();

  fireEvent.click(within(dialog).getByRole("button", { name: "Add link" }));
  fireEvent.change(within(dialog).getByLabelText("Mydia user for link"), {
    target: { value: BOB.id },
  });
  fireEvent.change(within(dialog).getByLabelText("Remote account ID"), {
    target: { value: "remote-2" },
  });
  fireEvent.change(within(dialog).getByLabelText("Remote username"), {
    target: { value: "Bob" },
  });
  fireEvent.change(within(dialog).getByLabelText("Access token"), {
    target: { value: "bob-token" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));

  expect(await within(dialog).findByText("Bob")).toBeInTheDocument();
  const post = calls.find((c) => c.method === "POST" && c.path.endsWith("/links"));
  expect(post?.body).toEqual({
    user_id: BOB.id,
    remote_user_id: "remote-2",
    remote_username: "Bob",
    access_token: "bob-token",
    enabled: true,
  });

  fireEvent.click(within(dialog).getByRole("button", { name: "Edit alice-remote" }));
  fireEvent.change(within(dialog).getByLabelText("Remote username"), {
    target: { value: "alice-renamed" },
  });
  fireEvent.click(within(dialog).getByRole("button", { name: "Save" }));
  await waitFor(() => {
    const patch = calls.find((c) => c.method === "PATCH" && c.path.includes("/links/"));
    expect(patch?.body).toEqual({
      remote_user_id: "remote-1",
      remote_username: "alice-renamed",
      access_token: "link-token",
      enabled: true,
    });
  });

  fireEvent.click(within(dialog).getByRole("button", { name: "Delete alice-remote" }));
  await waitFor(() =>
    expect(calls.some((c) => c.method === "DELETE" && c.path.includes("/links/"))).toBe(true),
  );
  expect(await within(dialog).findByText("No links yet")).toBeInTheDocument();
});

test("sync_now_queues_watched_sync", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/sync": {
        status: 202,
        body: { queued: true, job_id: 7 },
      },
    }),
  );
  renderApp("/admin/media-servers");
  const article = await findRow("Living Room");
  fireEvent.click(within(article).getByRole("button", { name: "Sync now" }));
  expect(await screen.findByText("Watched sync queued for Living Room")).toBeInTheDocument();
  expect(calls.some((c) => c.method === "POST" && c.path.endsWith("/sync"))).toBe(true);
});

test("last_sync_run_shows_skip_and_error_details", async () => {
  const failing = server({ id: "00000000-0000-4000-8000-0000000000a2", name: "Bedroom" });
  stubApi(
    base({
      "GET /api/v1/media-servers/configs": { body: [server(), failing] },
      "GET /api/v1/media-servers/sync-runs": {
        body: [
          syncRun({ status: "skipped", skip_reason: "no_token", counts: {} }),
          syncRun({
            provider_instance_id: failing.id,
            status: "error",
            error: "Unauthorized",
            counts: {},
          }),
        ],
      },
    }),
  );
  renderApp("/admin/media-servers");
  const living = await findRow("Living Room");
  expect(within(living).getByText("No API token configured")).toBeInTheDocument();
  expect(
    within(living).getByText(
      "This server has no API token, so sync could not authenticate. Add one and save.",
    ),
  ).toBeInTheDocument();
  expect(within(rowOf("Bedroom")).getByText("Unauthorized")).toBeInTheDocument();
});

test("accounts_modal_shows_empty_remote_accounts_and_error", async () => {
  stubApi(
    base({
      "GET /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/links": { body: [] },
      "GET /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/accounts": [
        { body: [] },
        { status: 422, body: { error: { code: "invalid", message: "Unsupported provider" } } },
      ],
      "GET /api/v1/accounts/users": { body: [ALICE] },
      "GET /api/v1/media-servers/configs/00000000-0000-4000-8000-0000000000a1/watch-sync": {
        body: watchStatus({ link_count: 0 }),
      },
    }),
  );
  renderApp("/admin/media-servers");
  const article = await findRow("Living Room");
  fireEvent.click(within(article).getByRole("button", { name: /^Accounts/ }));
  const dialog = screen.getByRole("dialog", { name: "Jellyfin accounts" });
  expect(
    await within(dialog).findByText(
      "This Jellyfin server reported no accounts, so there is nothing to map yet.",
    ),
  ).toBeInTheDocument();
  expect(within(dialog).getByText("No links yet")).toBeInTheDocument();
});
