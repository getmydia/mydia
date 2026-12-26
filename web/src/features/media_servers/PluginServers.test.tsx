import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

const ID = "00000000-0000-4000-8000-0000000000b1";
const SESSION = "00000000-0000-4000-8000-0000000000c1";
const LIST = "/api/v1/plugins/media-servers";
const INSTANCE = `/api/v1/plugins/plex/instances/${ID}`;
const SETUP = "/api/v1/plugins/plex/setup";
const BOB = "00000000-0000-4000-8000-000000000002";

const run = (over: Record<string, unknown> = {}) => ({
  id: "00000000-0000-4000-8000-0000000000d1",
  provider: "plugin:plex",
  provider_instance_id: ID,
  status: "ok",
  counts: { pulled: 4, pushed: 2 },
  error: null,
  ...over,
});

const instance = (over: Record<string, unknown> = {}) => ({
  id: ID,
  name: "Attic",
  enabled: true,
  read_only: false,
  plugin_slug: "plex",
  plugin_name: "Plex",
  setup: true,
  approved_endpoints: [
    { scheme: "http", host: "10.0.0.8", port: 32400, label: "http://10.0.0.8:32400" },
    {
      scheme: "https",
      host: "media.example.com",
      port: 443,
      label: "https://media.example.com:443",
    },
  ],
  health: { status: "ok", message: null, action: null, checked_at: "2026-12-15T10:00:00Z" },
  last_run: run(),
  links: [
    { id: "l1", name: "ada-remote", status: "active" },
    { id: "l2", name: "bob-remote", status: "error" },
  ],
  ...over,
});

const session = (over: Record<string, unknown> = {}) => ({
  body: {
    session_id: SESSION,
    slug: "plex",
    instance_id: ID,
    status: "active",
    error: null,
    screen: null,
    ...over,
  },
});
const doneSession = session({ status: "done", screen: { kind: "done", summary: "All set." } });

function setup(
  instances: unknown[],
  routes: Record<string, unknown> = {},
  over: Record<string, unknown> = {},
) {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/accounts/users": {
      body: [user("admin"), { ...user("user"), id: BOB, username: "bob" }],
    },
    "GET /api/v1/media-servers/configs": { body: [] },
    "GET /api/v1/media-servers/health": { body: {} },
    "GET /api/v1/media-servers/sync-runs": { body: [] },
    [`GET ${LIST}`]: {
      body: {
        plugins: [{ slug: "plex", name: "Plex" }],
        instances,
        legacy_declarations: [],
        ...over,
      },
    },
    ...routes,
  } as Parameters<typeof stubApi>[0]);
  renderApp("/admin/media-servers");
  return calls;
}

const row = async (id = ID) =>
  within(
    await waitFor(() => {
      const el = document.getElementById(`plugin-instance-${id}`);
      expect(el).not.toBeNull();
      return el as HTMLElement;
    }),
  );
const sent = (calls: ReturnType<typeof stubApi>, method: string, path: string) =>
  calls.filter((c) => c.method === method && c.path.split("?")[0] === path);

test("plugin_servers_replace_the_empty_state_and_count", async () => {
  setup([instance()]);
  const attic = await row();
  expect(screen.getByRole("heading", { name: /Plugin servers/ })).toHaveTextContent("1");
  expect(document.getElementById("media-servers-empty")).toBeNull();
  expect(document.getElementById("admin-page-count")).toHaveTextContent("1");
  expect(attic.getByText("Plex plugin")).toBeInTheDocument();
  expect(attic.getByText("Healthy")).toHaveClass("badge-success");
  expect(attic.getByText("Active")).toHaveClass("badge-success");
  expect(attic.getByText(/^Checked /)).toBeInTheDocument();
  expect(attic.getByText("Synced: pulled 4, pushed 2")).toHaveClass("badge-success");
  expect(attic.getByText("http://10.0.0.8:32400")).toBeInTheDocument();
  expect(attic.getByText("ada-remote")).toHaveClass("badge-success", "badge-outline");
  expect(attic.getByText("bob-remote")).toHaveClass("badge-error");
  const names = attic.getAllByRole("button").map((b) => b.getAttribute("aria-label"));
  expect(names).toEqual([
    "Remove address",
    "Remove address",
    "Sync now",
    "Test",
    "Accounts",
    "Reconnect",
    "Disable",
    "Delete",
  ]);
});

test("without_plugin_servers_the_empty_state_shows_and_the_menu_offers_the_plugin", async () => {
  setup([]);
  expect(await screen.findByText("No media servers connected")).toBeInTheDocument();
  expect(document.getElementById("plugin-servers")).toBeNull();
  const menu = document.getElementById("add-server-menu") as HTMLElement;
  expect(
    within(menu)
      .getAllByRole("listitem")
      .map((li) => li.textContent),
  ).toEqual(["Plex", "Jellyfin"]);
});

test("empty_media_servers_offers_plex", async () => {
  setup([]);
  fireEvent.click(await screen.findByRole("button", { name: "Connect Plex" }));
  expect(document.getElementById("plugin-setup-modal")).not.toBeNull();
});

test("empty_media_servers_without_the_plex_plugin_offers_only_jellyfin", async () => {
  setup([], {}, { plugins: [] });
  expect(await screen.findByRole("button", { name: "Connect a server" })).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Connect Plex" })).not.toBeInTheDocument();
});

test("a_plugin_without_setup_has_no_accounts_or_reconnect", async () => {
  setup([instance({ setup: false, enabled: false, last_run: null, links: [] })]);
  const attic = await row();
  expect(attic.queryByRole("button", { name: "Accounts" })).toBeNull();
  expect(attic.queryByRole("button", { name: "Reconnect" })).toBeNull();
  expect(attic.getByRole("button", { name: "Enable" })).toBeEnabled();
  expect(attic.getByText("Inactive")).toHaveClass("badge-ghost");
});

test("a_declared_plugin_server_is_read_only", async () => {
  setup([
    instance({
      read_only: true,
      health: { status: "unauthorized", message: "Token refused", action: "reconnect" },
    }),
  ]);
  const attic = await row();
  expect(attic.getByText("ENV")).toBeInTheDocument();
  expect(attic.getByText("Sign-in expired")).toHaveClass("badge-error");
  expect(attic.getByText("Token refused")).toBeInTheDocument();
  expect(attic.queryByRole("button", { name: "Remove address" })).toBeNull();
  // Only the disabled row action, not the health action.
  expect(attic.getAllByRole("button", { name: "Reconnect" })).toHaveLength(1);
  for (const name of ["Accounts", "Reconnect", "Disable", "Delete"]) {
    expect(attic.getByRole("button", { name })).toBeDisabled();
  }
  expect(attic.getByRole("button", { name: "Sync now" })).toBeEnabled();
  expect(attic.getByRole("button", { name: "Test" })).toBeEnabled();
});

test.each([
  [
    run({ status: "partial", counts: { errors: 2 }, error: "two items" }),
    "Partly synced: 2 errors",
  ],
  [run({ status: "partial", counts: {} }), "Partly synced"],
  [run({ status: "skipped", counts: null }), "Skipped"],
  [run({ status: "error", counts: null, error: "boom" }), "Failed"],
])("the_last_run_reads_as_elixir_words_it %#", async (last_run, label) => {
  setup([instance({ last_run })]);
  expect((await row()).getByText(label)).toBeInTheDocument();
});

test("the_deprecation_banner_names_the_servers_to_move", async () => {
  setup([], {}, { legacy_declarations: ["Old Plex"] });
  expect(await screen.findByText("Plex is now configured as a plugin.")).toBeInTheDocument();
  const banner = document.getElementById("plex-deprecation-banner") as HTMLElement;
  expect(within(banner).getByText("Old Plex")).toBeInTheDocument();
  expect(banner).toHaveTextContent("MEDIA_SERVER_<N>_* or media_servers:");
});

test("row_actions_call_the_plugin_api_and_refresh", async () => {
  const confirm = vi.spyOn(window, "confirm").mockReturnValue(false);
  const calls = setup([instance()], {
    [`POST ${INSTANCE}/sync`]: { body: { message: "started" } },
    [`POST ${INSTANCE}/health`]: { body: { status: "ok" } },
    [`PATCH ${INSTANCE}`]: { body: {} },
    [`DELETE ${INSTANCE}`]: { body: { message: "deleted" } },
    [`DELETE ${INSTANCE}/endpoints`]: { body: {} },
  });
  const attic = await row();

  fireEvent.click(attic.getByRole("button", { name: "Sync now" }));
  expect(await screen.findByText("Sync started for Attic")).toBeInTheDocument();
  fireEvent.click(attic.getByRole("button", { name: "Test" }));
  expect(await screen.findByText("Checking connection...")).toBeInTheDocument();
  await waitFor(() => expect(sent(calls, "POST", `${INSTANCE}/health`)).toHaveLength(1));
  fireEvent.click(attic.getByRole("button", { name: "Disable" }));
  await waitFor(() => expect(sent(calls, "PATCH", INSTANCE)[0]?.body).toEqual({ enabled: false }));

  fireEvent.click(attic.getAllByRole("button", { name: "Remove address" })[1] as HTMLElement);
  fireEvent.click(attic.getByRole("button", { name: "Delete" }));
  expect(confirm.mock.calls.map(([text]) => text)).toEqual([
    "Remove this address? The plugin will no longer be able to reach it.",
    "Delete Attic? Its account links and sync state are removed.",
  ]);
  expect(calls.filter((c) => c.method === "DELETE")).toEqual([]);

  confirm.mockReturnValue(true);
  fireEvent.click(attic.getAllByRole("button", { name: "Remove address" })[1] as HTMLElement);
  await waitFor(() =>
    expect(sent(calls, "DELETE", `${INSTANCE}/endpoints`)[0]?.path).toBe(
      `${INSTANCE}/endpoints?scheme=https&host=media.example.com&port=443`,
    ),
  );
  fireEvent.click(attic.getByRole("button", { name: "Delete" }));
  expect(await screen.findByText("Attic deleted")).toBeInTheDocument();
  await waitFor(() => expect(sent(calls, "GET", LIST).length).toBeGreaterThan(1));
});

test("a_refused_or_vanished_server_says_so", async () => {
  setup([instance()], {
    [`PATCH ${INSTANCE}`]: {
      status: 403,
      body: { error: { code: "capability_denied", message: "Read-only here." } },
    },
    [`POST ${INSTANCE}/sync`]: {
      status: 404,
      body: { error: { code: "not_found", message: "not found" } },
    },
  });
  const attic = await row();
  fireEvent.click(attic.getByRole("button", { name: "Disable" }));
  expect(await screen.findByText("Read-only here.")).toBeInTheDocument();
  fireEvent.click(attic.getByRole("button", { name: "Sync now" }));
  expect(await screen.findByText("That server no longer exists")).toBeInTheDocument();
});

test("the_entry_step_follows_the_button", async () => {
  const calls = setup(
    [
      instance({
        health: { status: "degraded", message: "Moved", action: "confirm_endpoints" },
      }),
    ],
    {
      [`POST ${SETUP}/start`]: session({ screen: { kind: "choice", title: "Pick", options: [] } }),
      [`POST ${SETUP}/${SESSION}/cancel`]: { body: { message: "cancelled" } },
    },
  );
  const attic = await row();
  for (const name of ["Confirm new addresses", "Accounts", "Reconnect"]) {
    fireEvent.click(attic.getByRole("button", { name }));
    await screen.findByText("Pick");
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  }
  expect(sent(calls, "POST", `${SETUP}/start`).map((c) => c.body)).toEqual([
    { instance_id: ID, step: "confirm-endpoints" },
    { instance_id: ID, step: "accounts" },
    { instance_id: ID, step: "start" },
  ]);
  expect(sent(calls, "POST", `${SETUP}/${SESSION}/cancel`)).toHaveLength(3);
});

test("setup_walks_choice_form_and_mapping_to_done", async () => {
  const form = {
    kind: "form",
    title: "Details",
    fields: [
      {
        key: "url",
        label: "URL",
        field_type: "url",
        required: true,
        options: [],
        default_value: "",
      },
      { key: "token", label: "Token", field_type: "secret", required: false, options: [] },
      { key: "mode", label: "Mode", field_type: "enum", required: true, options: ["fast", "slow"] },
    ],
  };
  const calls = setup([], {
    [`POST ${SETUP}/start`]: session({
      screen: {
        kind: "choice",
        title: "Pick a server",
        options: [
          {
            id: "lan",
            label: "Living room",
            detail: "Local",
            badge: "new",
            endpoints: [{ label: "http://10.0.0.8:32400", private: true }],
          },
        ],
      },
    }),
    [`POST ${SETUP}/${SESSION}/advance`]: [
      session({ screen: form }),
      session({ screen: form, error: "URL is required." }),
      session({
        screen: {
          kind: "mapping",
          title: "Who is who?",
          accounts: [
            { id: "a1", name: "Ada", admin: true },
            { id: "a2", name: "Bob", admin: false },
          ],
          suggestions: [{ remote_account_id: "a1", user_id: user().id }],
        },
      }),
      doneSession,
    ],
  });
  await screen.findByText("No media servers connected");
  fireEvent.click(document.getElementById("add-server-plugin-plex") as HTMLElement);

  const option = await screen.findByRole("button", { name: /Living room/ });
  expect(option).toHaveTextContent("http://10.0.0.8:32400");
  expect(within(option).getByText("private network")).toHaveClass("badge-warning");
  fireEvent.click(option);

  const token = await screen.findByLabelText("Token");
  expect(token).toHaveAttribute("type", "password");
  fireEvent.change(token, { target: { value: "typed" } });
  fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("URL is required.");
  // The same form again keeps what was typed.
  expect(screen.getByLabelText("Token")).toHaveValue("typed");
  fireEvent.change(screen.getByLabelText("URL"), { target: { value: "http://10.0.0.8:32400" } });
  fireEvent.click(screen.getByRole("button", { name: "Continue" }));

  const ada = await screen.findByLabelText("Ada");
  await within(ada).findByRole("option", { name: "bob" });
  expect(ada).toHaveValue(user().id);
  expect(screen.getByLabelText("Bob")).toHaveValue("");
  expect(screen.queryByRole("alert")).toBeNull();
  fireEvent.change(screen.getByLabelText("Bob"), { target: { value: BOB } });
  fireEvent.click(screen.getByRole("button", { name: "Save links" }));

  expect(await screen.findByText("All set.")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Cancel" })).toBeNull();
  const lists = sent(calls, "GET", LIST).length;
  fireEvent.click(screen.getByRole("button", { name: "Close" }));
  expect(await screen.findByText("Server saved")).toBeInTheDocument();
  await waitFor(() => expect(sent(calls, "GET", LIST).length).toBeGreaterThan(lists));

  expect(sent(calls, "POST", `${SETUP}/start`).map((c) => c.body)).toEqual([
    { instance_id: null, step: "start" },
  ]);
  expect(sent(calls, "POST", `${SETUP}/${SESSION}/advance`).map((c) => c.body)).toEqual([
    { option_id: "lan" },
    { url: "", token: "typed", mode: "fast" },
    { url: "http://10.0.0.8:32400", token: "typed", mode: "fast" },
    { mapping: { a1: user().id, a2: BOB } },
  ]);
  expect(sent(calls, "POST", `${SETUP}/${SESSION}/cancel`)).toEqual([]);
});

const auth = (url: string) =>
  session({ screen: { kind: "external_auth", url, poll_after_seconds: 2, message: null } });

test("an_external_sign_in_is_polled_and_again_when_its_window_closes", async () => {
  const popup = { closed: false, close: vi.fn() };
  const open = vi.fn(() => popup);
  vi.stubGlobal("open", open);
  const calls = setup([], {
    [`POST ${SETUP}/start`]: auth("https://auth.example.com/"),
    [`POST ${SETUP}/${SESSION}/poll`]: [auth("https://auth.example.com/"), doneSession],
  });
  const polls = () => sent(calls, "POST", `${SETUP}/${SESSION}/poll`).length;
  await screen.findByText("No media servers connected");
  vi.useFakeTimers({ shouldAdvanceTime: true });
  fireEvent.click(document.getElementById("add-server-plugin-plex") as HTMLElement);

  expect(await screen.findByRole("link", { name: "Open the sign-in page" })).toHaveAttribute(
    "href",
    "https://auth.example.com/",
  );
  expect(open).toHaveBeenCalledWith(
    "https://auth.example.com/",
    "mydia_external_auth",
    expect.stringContaining("width=800,height=700"),
  );
  expect(polls()).toBe(0);
  await act(() => vi.advanceTimersByTimeAsync(2000));
  expect(polls()).toBe(1);
  // Polling keeps the window; closing it asks at once.
  expect(open).toHaveBeenCalledTimes(1);
  expect(popup.close).not.toHaveBeenCalled();
  popup.closed = true;
  await act(() => vi.advanceTimersByTimeAsync(600));
  expect(polls()).toBe(2);
  expect(await screen.findByText("All set.")).toBeInTheDocument();
});

test("a_sign_in_address_that_is_no_web_page_is_never_opened", async () => {
  const open = vi.fn();
  vi.stubGlobal("open", open);
  setup([], { [`POST ${SETUP}/start`]: auth("javascript:alert(1)") });
  await screen.findByText("No media servers connected");
  fireEvent.click(document.getElementById("add-server-plugin-plex") as HTMLElement);
  await screen.findByText("Finish signing in in the window that opened.");
  expect(open).not.toHaveBeenCalled();
  expect(screen.queryByRole("link", { name: "Open the sign-in page" })).toBeNull();
});

test("setup_that_cannot_start_shows_why_and_closes_without_a_session", async () => {
  const calls = setup([instance()], {
    [`POST ${SETUP}/start`]: [
      { status: 422, body: { error: { code: "invalid", message: "The plugin is busy" } } },
      { status: 404, body: { error: { code: "not_found", message: "not found" } } },
    ],
  });
  const attic = await row();
  fireEvent.click(attic.getByRole("button", { name: "Reconnect" }));
  expect(await screen.findByRole("alert")).toHaveTextContent(
    "Setup could not start: The plugin is busy",
  );
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  fireEvent.click(attic.getByRole("button", { name: "Reconnect" }));
  expect(await screen.findByRole("alert")).toHaveTextContent("This instance no longer exists.");
  expect(calls.filter((c) => c.path.endsWith("/cancel"))).toEqual([]);
});

test("cancelling_a_running_step_waits_for_its_session", async () => {
  const calls = setup([], {
    [`POST ${SETUP}/start`]: session({ screen: { kind: "choice", title: "Pick", options: [] } }),
    [`POST ${SETUP}/${SESSION}/cancel`]: { body: { message: "cancelled" } },
  });
  await screen.findByText("No media servers connected");
  fireEvent.click(document.getElementById("add-server-plugin-plex") as HTMLElement);
  // Still starting: there is no session to cancel yet.
  fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(sent(calls, "POST", `${SETUP}/${SESSION}/cancel`)).toHaveLength(1);
  expect(screen.queryByText("Server saved")).toBeNull();
});
