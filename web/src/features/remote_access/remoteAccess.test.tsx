import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { meQuery } from "../../app/auth";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const DEVICE = "00000000-0000-4000-8000-00000000d001";
const device = (over: Record<string, unknown> = {}) => ({
  id: DEVICE,
  device_name: "Living room TV",
  platform: "android",
  created_at: "2026-12-01T00:00:00Z",
  is_revoked: false,
  last_seen_at: new Date().toISOString(),
  online: true,
  revoked_at: null,
  node_id: null,
  ...over,
});

const claim = (over: Record<string, unknown> = {}) => ({
  code: "ABC234",
  expires_at: new Date(Date.now() + 300_000).toISOString(),
  relay_registered: true,
  qr: { instance_id: "inst-1", node_addr: '{"id":"n1"}', claim_code: "ABC234" },
  ...over,
});

const base = (role: "user" | "admin", extra: Record<string, unknown> = {}) =>
  ({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user(role) },
    "GET /api/v1/remote-access/status": {
      body: {
        enabled: true,
        remote_access_enabled: true,
        connected_peers: 0,
        endpoint_addr: "{}",
        relay_connected: true,
      },
    },
    "GET /api/v1/remote-access/devices": { body: [device()] },
    ...extra,
  }) as Parameters<typeof stubApi>[0];

/** Stands in for the browser's EventSource; `emit` delivers one SSE message. */
class FakeEventSource {
  static last: FakeEventSource | null = null;
  listeners = new Map<string, ((e: MessageEvent) => void)[]>();
  constructor(public url: string) {
    FakeEventSource.last = this;
  }
  addEventListener(type: string, fn: (e: MessageEvent) => void) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), fn]);
  }
  close() {}
  emit(type: string, data: unknown) {
    for (const fn of this.listeners.get(type) ?? []) {
      fn(new MessageEvent(type, { data: JSON.stringify(data) }));
    }
  }
}

/** The Devices page's own button; the sidebar has one of the same name. */
function devicesPairButton(): HTMLElement {
  const button = document.getElementById("pair-device-button");
  expect(button).not.toBeNull();
  return button!;
}

const sidebarPairButton = () =>
  waitFor(() => {
    const button = document.getElementById("sidebar-pair-button");
    expect(button).not.toBeNull();
    return button!;
  });

test("sidebar_button_pairs_from_any_page", async () => {
  const calls = stubApi(base("user", { "POST /api/v1/remote-access/claims": { body: claim() } }));
  const { router } = renderApp("/calendar");
  const button = await sidebarPairButton();
  expect(button).toHaveTextContent("Pair a player");
  // On a phone the button is in the open drawer, which must not stay over the page.
  const drawer = document.getElementById("main-drawer") as HTMLInputElement;
  drawer.checked = true;

  fireEvent.click(button);
  const dialog = await screen.findByRole("dialog", { name: /Pair a player/ });
  expect(await within(dialog).findByText("ABC234")).toBeInTheDocument();
  expect(router.state.location.pathname).toBe("/calendar");
  expect(drawer.checked).toBe(false);
  expect(calls.filter((c) => c.path === "/api/v1/remote-access/claims")).toHaveLength(1);
});

test("sidebar_button_explains_on_devices_when_pairing_is_unavailable", async () => {
  const calls = stubApi(
    base("user", {
      "GET /api/v1/remote-access/status": {
        body: {
          enabled: false,
          remote_access_enabled: false,
          connected_peers: 0,
          relay_connected: false,
        },
      },
    }),
  );
  const { router } = renderApp("/calendar");
  fireEvent.click(await sidebarPairButton());
  expect(await screen.findByText("Pairing is unavailable")).toBeInTheDocument();
  expect(router.state.location.pathname).toBe("/devices");
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  expect(calls.some((c) => c.path === "/api/v1/remote-access/claims")).toBe(false);
});

test("code_expiring_after_the_dialog_closed_is_silent", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  stubApi(
    base("user", {
      "POST /api/v1/remote-access/claims": {
        body: claim({ expires_at: new Date(Date.now() + 5_000).toISOString() }),
      },
    }),
  );
  renderApp("/calendar");
  fireEvent.click(await sidebarPairButton());
  const dialog = await screen.findByRole("dialog", { name: /Pair a player/ });
  await within(dialog).findByText("ABC234");
  fireEvent.keyDown(dialog, { key: "Escape" });
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  await act(async () => {
    vi.advanceTimersByTime(6_000);
  });
  expect(screen.queryByText("Pairing code expired")).not.toBeInTheDocument();
});

test("expired_code_offers_a_new_one", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  stubApi(
    base("user", {
      "POST /api/v1/remote-access/claims": [
        { body: claim({ expires_at: new Date(Date.now() + 5_000).toISOString() }) },
        { body: claim({ code: "XYZ789" }) },
      ],
    }),
  );
  renderApp("/calendar");
  fireEvent.click(await sidebarPairButton());
  const dialog = await screen.findByRole("dialog", { name: /Pair a player/ });
  await within(dialog).findByText("ABC234");
  await act(async () => {
    vi.advanceTimersByTime(6_000);
  });
  expect(await within(dialog).findByText("Pairing code expired")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "New Code" }));
  expect(await within(dialog).findByText("XYZ789")).toBeInTheDocument();
});

test("late_unavailable_status_does_not_pull_the_user_to_devices", async () => {
  stubApi(base("user", { "GET /api/v1/remote-access/status": { status: 500, body: {} } }));
  const { router, queryClient } = renderApp("/calendar");
  const button = await sidebarPairButton();
  let fail = (_: Error) => {};
  const status = new Promise<never>((_, reject) => {
    fail = reject;
  });
  vi.spyOn(queryClient, "fetchQuery").mockReturnValueOnce(status);
  fireEvent.click(button);
  await waitFor(() => expect(button).toBeDisabled());
  await act(() => router.navigate({ to: "/movies" }));
  await act(async () => fail(new Error("late")));
  await waitFor(() => expect(button).toBeEnabled());
  expect(router.state.location.pathname).toBe("/movies");
});

test("failed_status_is_not_reported_as_turned_off", async () => {
  stubApi(base("admin", { "GET /api/v1/remote-access/status": { status: 500, body: {} } }));
  const { router } = renderApp("/calendar");
  fireEvent.click(await sidebarPairButton());
  expect(await screen.findByText(/Could not check whether pairing/)).toBeInTheDocument();
  expect(router.state.location.pathname).toBe("/devices");
  expect(screen.queryByRole("link", { name: "Turn it on" })).not.toBeInTheDocument();
});

test("another_account_never_sees_the_previous_code", async () => {
  stubApi(
    base("user", {
      "POST /api/v1/remote-access/claims": [{ body: claim() }, { body: claim({ code: "XYZ789" }) }],
    }),
  );
  const { queryClient } = renderApp("/calendar");
  fireEvent.click(await sidebarPairButton());
  await screen.findByText("ABC234");
  act(() => {
    queryClient.setQueryData(meQuery.queryKey, {
      ...user("user"),
      id: "00000000-0000-4000-8000-0000000000ff",
    } as never);
  });
  expect(await screen.findByText("XYZ789")).toBeInTheDocument();
  expect(screen.queryByText("ABC234")).not.toBeInTheDocument();
});

test("revoke_confirms_then_calls_api", async () => {
  const calls = stubApi(
    base("user", {
      [`POST /api/v1/remote-access/devices/${DEVICE}/revoke`]: {
        body: device({ is_revoked: true }),
      },
    }),
  );
  renderApp("/devices");
  const row = await screen.findByText("Living room TV");
  expect(row).toBeInTheDocument();

  fireEvent.click(document.getElementById(`revoke-device-${DEVICE}`)!);
  const dialog = await screen.findByRole("dialog", { name: "Revoke Access?" });
  expect(within(dialog).getByText(/Living room TV will be disconnected/)).toBeInTheDocument();
  // Nothing is sent until the confirmation.
  expect(calls.some((c) => c.method === "POST")).toBe(false);

  fireEvent.click(within(dialog).getByRole("button", { name: "Revoke" }));
  expect(await screen.findByText("Device revoked.")).toBeInTheDocument();
  const post = calls.find((c) => c.method === "POST");
  expect(post?.path).toBe(`/api/v1/remote-access/devices/${DEVICE}/revoke`);
  expect(post?.headers.get("x-mydia-csrf")).toBe("1");
});

test("clear_inactive_confirms_and_reports_count", async () => {
  const other = "00000000-0000-4000-8000-00000000d002";
  const calls = stubApi(
    base("user", {
      "GET /api/v1/remote-access/devices": {
        body: [
          device(),
          device({ id: other, device_name: "Old phone", online: false, last_seen_at: null }),
        ],
      },
      "POST /api/v1/remote-access/devices/clear-inactive": { body: { deleted: 1 } },
    }),
  );
  renderApp("/devices");
  fireEvent.click(await screen.findByRole("button", { name: "Clear inactive (1)" }));
  const dialog = await screen.findByRole("dialog", { name: "Clear Inactive Devices?" });
  expect(within(dialog).getByText("Old phone")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Clear All" }));
  expect(await screen.findByText("Removed 1 inactive device.")).toBeInTheDocument();
  expect(
    calls.some(
      (c) => c.method === "POST" && c.path === "/api/v1/remote-access/devices/clear-inactive",
    ),
  ).toBe(true);
});

test("pairing_modal_counts_down_and_closes_on_event", async () => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  vi.stubGlobal("EventSource", FakeEventSource);
  stubApi(base("user", { "POST /api/v1/remote-access/claims": { body: claim() } }));
  renderApp("/devices");
  fireEvent.click(await waitFor(devicesPairButton));

  const dialog = await screen.findByRole("dialog", { name: /Pair a player/ });
  expect(await within(dialog).findByText("ABC234")).toBeInTheDocument();
  const qr = await within(dialog).findByTestId("pairing-qr");
  expect(JSON.parse(qr.dataset.content!)).toEqual({
    instance_id: "inst-1",
    node_addr: '{"id":"n1"}',
    claim_code: "ABC234",
  });
  expect(qr.querySelector("svg")).not.toBeNull();
  expect(within(dialog).getByText("Ready for pairing")).toBeInTheDocument();
  const countdown = within(dialog).getByText(/^\d:\d\d$/);
  expect(countdown.textContent).toBe("5:00");

  await act(async () => {
    vi.advanceTimersByTime(3000);
  });
  await waitFor(() => expect(countdown.textContent).toBe("4:57"));

  // Another user's pairing does not close it; this user's does.
  act(() =>
    FakeEventSource.last!.emit("remote_access.claim_consumed", {
      payload: { user_id: "00000000-0000-4000-8000-0000000000ff" },
    }),
  );
  expect(screen.getByRole("dialog", { name: /Pair a player/ })).toBeInTheDocument();
  act(() =>
    FakeEventSource.last!.emit("remote_access.claim_consumed", {
      payload: { user_id: user("user").id },
    }),
  );
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  expect(screen.getByText("Device connected.")).toBeInTheDocument();
});

test("unregistered_relay_warns_and_hides_the_code", async () => {
  stubApi(
    base("user", {
      "POST /api/v1/remote-access/claims": { body: claim({ relay_registered: false }) },
    }),
  );
  renderApp("/devices");
  fireEvent.click(await waitFor(devicesPairButton));
  const dialog = await screen.findByRole("dialog", { name: /Pair a player/ });
  expect(await within(dialog).findByText("Typed code unavailable")).toBeInTheDocument();
  expect(within(dialog).queryByText("ABC234")).not.toBeInTheDocument();
  expect(await within(dialog).findByTestId("pairing-qr")).toBeInTheDocument();
});

test("pairing_is_unavailable_while_remote_access_is_off", async () => {
  stubApi(
    base("admin", {
      "GET /api/v1/remote-access/status": {
        body: {
          enabled: false,
          remote_access_enabled: false,
          connected_peers: 0,
          relay_connected: false,
        },
      },
    }),
  );
  renderApp("/devices");
  const notice = await screen.findByText("Pairing is unavailable");
  expect(notice).toBeInTheDocument();
  expect(await screen.findByRole("link", { name: "Turn it on" })).toHaveAttribute(
    "href",
    "/admin/remote-access",
  );
  expect(document.getElementById("pair-device-button")).toBeNull();
});

test("pairing_waits_for_the_relay_connection", async () => {
  stubApi(
    base("user", {
      "GET /api/v1/remote-access/status": {
        body: {
          enabled: true,
          remote_access_enabled: true,
          connected_peers: 0,
          endpoint_addr: "{}",
          relay_connected: false,
        },
      },
    }),
  );
  renderApp("/devices");
  expect(
    await screen.findByText("Connecting to the relay. Try again in a moment."),
  ).toBeInTheDocument();
  expect(document.getElementById("pair-device-button")).toBeNull();
});

test("devices_show_platform_icons_and_web_player_tile", async () => {
  stubApi(base("user"));
  renderApp("/devices");
  const row = (await screen.findByText("Living room TV")).closest(
    "#device-00000000-0000-4000-8000-00000000d001",
  )!;
  expect(row.querySelector('[data-icon="hero-device-phone-mobile"]')).not.toBeNull();
  const web = document.getElementById("download-web");
  expect(web).toHaveAttribute("href", "/player");
  expect(web).toHaveTextContent("Play in this browser");
});

const config = (over: Record<string, unknown> = {}) => ({
  enabled: true,
  enabled_source: "database",
  relay_connected: true,
  relay_url: "https://relay.example.com",
  relay_urls: [],
  relay_urls_source: "default",
  direct_urls: ["https://mydia.example.com"],
  detected_direct_urls: ["http://192.168.1.5:4000"],
  node_id: "abcdef0123456789",
  connection_type: null,
  ...over,
});

beforeEach(() => {
  vi.unstubAllGlobals();
});

test("env_locked_toggle_is_read_only", async () => {
  stubApi(
    base("admin", {
      "GET /api/v1/remote-access/config": {
        body: config({
          enabled_source: "env",
          relay_urls: ["https://r.example.com"],
          relay_urls_source: "env",
        }),
      },
    }),
  );
  renderApp("/admin/remote-access");
  const toggle =
    (await screen.findByText(/Set by ENABLE_REMOTE_ACCESS/)) &&
    (document.getElementById("remote-access-toggle") as HTMLInputElement);
  expect(toggle).toBeDisabled();
  expect(toggle).toBeChecked();
  expect(screen.getAllByText("ENV").length).toBe(2);
  expect(screen.getByText(/Set by ENABLE_REMOTE_ACCESS/)).toBeInTheDocument();
  expect(within(document.getElementById("relay-urls-form")!).getByRole("textbox")).toBeDisabled();
  expect(screen.queryByRole("button", { name: "Save" })).not.toBeInTheDocument();
  expect(screen.getByText(/Set by IROH_RELAY_URL/)).toBeInTheDocument();
});

test("admin_toggles_adds_direct_url_and_saves_relay", async () => {
  let current = config();
  const calls = stubApi(
    base("admin", {
      "GET /api/v1/remote-access/config": () => ({ body: current }),
      "PUT /api/v1/remote-access/config": (c: Call) => {
        const body = c.body as Record<string, unknown>;
        if (Array.isArray(body.relay_urls) && body.relay_urls.includes("http://bad.example.com")) {
          return {
            status: 422,
            body: {
              error: "Validation failed",
              details: { relay_urls: ["http://bad.example.com is not an https URL"] },
            },
          };
        }
        current = { ...current, ...body } as typeof current;
        return { body: current };
      },
    }),
  );
  renderApp("/admin/remote-access");
  await screen.findByText("https://mydia.example.com");
  const direct = document.getElementById("direct-urls")!;
  expect(within(direct).getByText("https://mydia.example.com")).toBeInTheDocument();
  expect(
    within(document.getElementById("detected-urls")!).getByText("http://192.168.1.5:4000"),
  ).toBeInTheDocument();

  fireEvent.click(within(direct).getByRole("button", { name: "Add URL" }));
  const modal = await screen.findByRole("dialog", { name: "Add direct URL" });
  fireEvent.change(within(modal).getByRole("textbox"), {
    target: { value: "https://new.example.com" },
  });
  fireEvent.click(within(modal).getByRole("button", { name: "Add" }));
  expect(await screen.findByText("Direct URL added successfully")).toBeInTheDocument();
  expect(calls.find((c) => c.method === "PUT")?.body).toEqual({
    direct_urls: ["https://mydia.example.com", "https://new.example.com"],
  });
  expect(await within(direct).findByText("https://new.example.com")).toBeInTheDocument();

  const relay = within(document.getElementById("relay-urls-form")!).getByRole("textbox");
  fireEvent.change(relay, { target: { value: "http://bad.example.com" } });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(
    await screen.findByText("http://bad.example.com is not an https URL."),
  ).toBeInTheDocument();
  fireEvent.change(relay, {
    target: { value: "https://relay.example.org, https://r2.example.org" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Save" }));
  expect(await screen.findByText("Relay saved")).toBeInTheDocument();
  expect(calls.filter((c) => c.method === "PUT").at(-1)?.body).toEqual({
    relay_urls: ["https://relay.example.org", " https://r2.example.org"],
  });

  fireEvent.click(document.getElementById("remote-access-toggle")!);
  expect(await screen.findByText("Remote access disabled")).toBeInTheDocument();
  expect(calls.filter((c) => c.method === "PUT").at(-1)?.body).toEqual({ enabled: false });
});
