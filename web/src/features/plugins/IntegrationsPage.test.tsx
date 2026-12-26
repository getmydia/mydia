import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const link = (over: Record<string, unknown> = {}) => ({
  id: "00000000-0000-4000-8000-0000000000l1",
  instance_id: "00000000-0000-4000-8000-0000000000i1",
  plugin_slug: "trakt",
  user_id: user().id,
  role: "user",
  source: "setup",
  status: "active",
  external_user_id: "u1",
  external_username: "alice",
  instance_name: "Home",
  plugin_name: "Trakt",
  last_error: null,
  ...over,
});

const connectable = (over: Record<string, unknown> = {}) => ({
  slug: "trakt",
  name: "Trakt",
  client_id: "cid",
  allowed_hosts: ["trakt.tv"],
  connection: null,
  ...over,
});

const grant = {
  id: "00000000-0000-4000-8000-0000000000g1",
  plugin_slug: "trakt",
  surface: "playback:watched",
  scope: "always",
  created_at: "2026-12-01T00:00:00Z",
};

function base(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/plugins/pages": { body: [] },
    "GET /api/v1/plugins/connectable": { body: [connectable()] },
    "GET /api/v1/plugins/account-links": { body: [] },
    "GET /api/v1/plugins/grants": { body: [] },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("renders_connectable_states_linked_accounts_and_grant_permissions", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/plugins/connectable": {
        body: [
          connectable({ slug: "trakt", name: "Trakt", connection: link({ status: "active" }) }),
          connectable({
            slug: "simkl",
            name: "Simkl",
            connection: link({ id: "l2", plugin_slug: "simkl", status: "error" }),
          }),
          connectable({ slug: "letterboxd", name: "Letterboxd", connection: null }),
        ],
      },
      "GET /api/v1/plugins/account-links": { body: [link()] },
      "GET /api/v1/plugins/grants": { body: [grant] },
      "DELETE /api/v1/plugins/grants/00000000-0000-4000-8000-0000000000g1": {
        body: { message: "revoked" },
      },
    }),
  );
  renderApp("/integrations");

  expect(
    await screen.findByRole("heading", { level: 1, name: "Integrations" }),
  ).toBeInTheDocument();
  expect(
    screen.getByText("Connect external services to sync your watch history."),
  ).toBeInTheDocument();

  const trakt = await screen.findByText("Trakt", { selector: "h3" });
  expect(trakt).toBeInTheDocument();
  expect(
    screen.getByText(
      /This connection is managed by the third-party plugin Trakt; it will be able to read your watch history/,
    ),
  ).toBeInTheDocument();
  const traktConn = document.getElementById("plugin-conn-trakt")!;
  expect(within(traktConn).getByText("Connected")).toBeInTheDocument();
  expect(within(traktConn).getByRole("button", { name: "Disconnect" })).toBeInTheDocument();

  const simkl = document.getElementById("plugin-conn-simkl")!;
  expect(within(simkl).getByText("Needs reconnect")).toBeInTheDocument();
  expect(within(simkl).getByRole("button", { name: "Reconnect" })).toBeInTheDocument();

  const letterboxd = document.getElementById("plugin-conn-letterboxd")!;
  expect(
    within(letterboxd).getByRole("button", { name: "Connect Letterboxd" }),
  ).toBeInTheDocument();

  expect(screen.getByText("Linked accounts")).toBeInTheDocument();
  expect(screen.getByText(/An administrator linked these accounts to you/)).toBeInTheDocument();
  expect(screen.getByText("alice")).toBeInTheDocument();
  expect(screen.getByText("on Home (Trakt)")).toBeInTheDocument();
  expect(screen.getByText("Active")).toHaveClass("badge-success");

  expect(screen.getByText("Plugin permissions")).toBeInTheDocument();
  expect(screen.getByText("Watch history")).toBeInTheDocument();
  expect(screen.getByText("Always")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Revoke" }));
  await waitFor(() =>
    expect(
      calls.some(
        (call) =>
          call.method === "DELETE" &&
          call.path === "/api/v1/plugins/grants/00000000-0000-4000-8000-0000000000g1",
      ),
    ).toBe(true),
  );
});

test("empty_state_for_admin_and_non_admin", async () => {
  stubApi(
    base({
      "GET /api/v1/plugins/connectable": { body: [] },
      "GET /api/v1/plugins/account-links": { body: [] },
    }),
  );
  renderApp("/integrations");
  expect(
    await screen.findByText("No integrations yet. Install a plugin that connects to a service."),
  ).toBeInTheDocument();
  expect(screen.getByRole("link", { name: "Browse plugins" })).toHaveAttribute(
    "href",
    "/admin/plugins",
  );
});

test("integrations_links_admins_to_plugins", async () => {
  stubApi(base());
  renderApp("/integrations");
  expect(await screen.findByRole("link", { name: "Browse plugins" })).toHaveAttribute(
    "href",
    "/admin/plugins",
  );
});

test("integrations_links_nobody_else_to_plugins", async () => {
  stubApi(base({ "GET /api/v1/accounts/me": { body: user("user") } }));
  renderApp("/integrations");
  await screen.findByRole("heading", { level: 1, name: "Integrations" });
  expect(screen.queryByRole("link", { name: "Browse plugins" })).not.toBeInTheDocument();
});

test("non_admin_sees_install_request_message", async () => {
  stubApi(
    base({
      "GET /api/v1/accounts/me": { body: user("user") },
      "GET /api/v1/plugins/connectable": { body: [] },
      "GET /api/v1/plugins/account-links": { body: [] },
    }),
  );
  renderApp("/integrations");
  expect(
    await screen.findByText(
      "No integrations are available yet. Ask your administrator to install one.",
    ),
  ).toBeInTheDocument();
});

test("connect_polls_device_flow_until_connected_and_flashes", async () => {
  let connected = false;
  const calls = stubApi(
    base({
      "GET /api/v1/plugins/connectable": () => ({
        body: [
          connectable({
            connection: connected ? link({ status: "active", source: "user_flow" }) : null,
          }),
        ],
      }),
      "POST /api/v1/plugins/integrations/trakt/connect": {
        body: {
          user_code: "ABCD-1234",
          device_code: "device-1",
          verification_url: "https://trakt.tv/activate",
          interval_ms: 20,
          expires_in_s: 900,
        },
      },
      "POST /api/v1/plugins/integrations/trakt/poll": [
        { body: { status: "pending" } },
        { body: { status: "pending" } },
        () => {
          connected = true;
          return { body: { status: "connected" } };
        },
      ],
    }),
  );
  renderApp("/integrations");
  fireEvent.click(await screen.findByRole("button", { name: "Connect Trakt" }));

  const pending = await screen.findByText("Waiting for authorization...");
  expect(pending).toBeInTheDocument();
  expect(screen.getByText("Go to the following URL and enter the code below:")).toBeInTheDocument();
  expect(screen.getByRole("link", { name: "https://trakt.tv/activate" })).toHaveAttribute(
    "href",
    "https://trakt.tv/activate",
  );
  expect(screen.getByText("ABCD-1234")).toBeInTheDocument();

  expect(await screen.findByText("Trakt connected.", {}, { timeout: 2000 })).toBeInTheDocument();
  await waitFor(() =>
    expect(screen.queryByText("Waiting for authorization...")).not.toBeInTheDocument(),
  );
  await waitFor(() =>
    expect(
      calls.filter((call) => call.path === "/api/v1/plugins/integrations/trakt/poll").length,
    ).toBeGreaterThanOrEqual(3),
  );
  const poll = calls.find((call) => call.path === "/api/v1/plugins/integrations/trakt/poll");
  expect(poll?.body).toEqual({ user_code: "ABCD-1234", device_code: "device-1" });
});

test("connect_reports_start_failure", async () => {
  stubApi(
    base({
      "POST /api/v1/plugins/integrations/trakt/connect": {
        status: 502,
        body: { error: { code: "unavailable", message: "network error" } },
      },
    }),
  );
  renderApp("/integrations");
  fireEvent.click(await screen.findByRole("button", { name: "Connect Trakt" }));
  expect(
    await screen.findByText("Could not start the connection. Please try again."),
  ).toBeInTheDocument();
});

test("poll_denied_shows_authorization_denied", async () => {
  stubApi(
    base({
      "POST /api/v1/plugins/integrations/trakt/connect": {
        body: {
          user_code: "ABCD-1234",
          device_code: "device-1",
          verification_url: null,
          interval_ms: 5,
          expires_in_s: 900,
        },
      },
      "POST /api/v1/plugins/integrations/trakt/poll": { body: { status: "denied" } },
    }),
  );
  renderApp("/integrations");
  fireEvent.click(await screen.findByRole("button", { name: "Connect Trakt" }));
  expect(
    await screen.findByText("Authorization was denied.", {}, { timeout: 2000 }),
  ).toBeInTheDocument();
});

test("poll_expired_shows_code_expired", async () => {
  stubApi(
    base({
      "POST /api/v1/plugins/integrations/trakt/connect": {
        body: {
          user_code: "ABCD-1234",
          device_code: "device-1",
          verification_url: null,
          interval_ms: 5,
          expires_in_s: 900,
        },
      },
      "POST /api/v1/plugins/integrations/trakt/poll": { body: { status: "expired" } },
    }),
  );
  renderApp("/integrations");
  fireEvent.click(await screen.findByRole("button", { name: "Connect Trakt" }));
  expect(
    await screen.findByText("The code expired. Please try again.", {}, { timeout: 2000 }),
  ).toBeInTheDocument();
});

test("disconnect_confirms_deletes_and_refreshes", async () => {
  let linked = true;
  const calls = stubApi(
    base({
      "GET /api/v1/plugins/connectable": () => ({
        body: [connectable({ connection: linked ? link({ status: "active" }) : null })],
      }),
      "DELETE /api/v1/plugins/integrations/trakt": () => {
        linked = false;
        return { body: { message: "disconnected" } };
      },
    }),
  );
  renderApp("/integrations");
  const traktConn = await waitFor(() => {
    const element = document.getElementById("plugin-conn-trakt");
    expect(element?.textContent).toContain("Connected");
    return element as HTMLElement;
  });
  fireEvent.click(within(traktConn).getByRole("button", { name: "Disconnect" }));

  const dialog = screen.getByRole("dialog", { name: "Disconnect" });
  expect(within(dialog).getByText("Disconnect Trakt?")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Disconnect" }));
  expect(await screen.findByText("Disconnected.")).toBeInTheDocument();
  expect(
    calls.some(
      (call) => call.method === "DELETE" && call.path === "/api/v1/plugins/integrations/trakt",
    ),
  ).toBe(true);
  expect(await screen.findByRole("button", { name: "Connect Trakt" })).toBeInTheDocument();
});
