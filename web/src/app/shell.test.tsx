import { QueryClient } from "@tanstack/react-query";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../test/app";
import { registerEventInvalidations, startLiveEvents } from "./events";

afterEach(() => vi.unstubAllGlobals());

const HEALTH = { body: { status: "ok", version: "0.1.0" } };

test("sidebar_hides_admin_for_user_role", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    "GET /api/v1/health": HEALTH,
  });
  renderApp("/");
  const nav = await screen.findByRole("navigation", { name: "Sidebar" });
  for (const label of [/^Home$/, /^Movies \d+$/, /^TV Shows \d+$/, /^Calendar$/, /^Activity$/]) {
    expect(within(nav).getByRole("link", { name: label })).toBeInTheDocument();
  }
  expect(within(nav).queryByText("Admin")).not.toBeInTheDocument();
  expect(within(nav).queryByRole("link", { name: "Users" })).not.toBeInTheDocument();
});

test("sidebar_shows_admin_hubs_for_admin", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/health": HEALTH,
    "GET /api/v1/shell/flags": { body: { player_enabled: true, import_lists_enabled: true } },
    "GET /api/v1/requests/stats": {
      body: { pending: 2, approved: 0, rejected: 0, total: 2, users: [] },
    },
    "GET /api/v1/library/import/pending": { body: { pending: 1 } },
    "GET /api/v1/downloads/": { body: { data: [] } },
  });
  renderApp("/admin/trash");
  const nav = await screen.findByRole("navigation", { name: "Sidebar" });
  expect(within(nav).getByText("Admin")).toBeInTheDocument();
  expect(within(nav).getByRole("link", { name: "Configuration" })).toHaveAttribute(
    "href",
    "/admin/quality",
  );
  expect(within(nav).getByRole("link", { name: "System" })).toHaveAttribute(
    "href",
    "/admin/status",
  );
  const plugins = within(nav).getByRole("link", { name: "Plugins" });
  expect(plugins).toHaveAttribute("href", "/admin/plugins");
  // The last of the Admin section.
  expect(document.getElementById("admin-nav-system")?.compareDocumentPosition(plugins)).toBe(
    Node.DOCUMENT_POSITION_FOLLOWING,
  );
  const administration = await within(nav).findByRole("link", { name: "Administration 2" });
  expect(administration).toHaveAttribute("href", "/admin/requests");
  // The hub holding the current page is active.
  expect(administration).toHaveClass("menu-active");
  expect(await within(nav).findByRole("link", { name: "Import 1" })).toHaveAttribute(
    "href",
    "/import",
  );
  expect(within(nav).getByRole("link", { name: "Import Lists" })).toHaveAttribute(
    "href",
    "/admin/import-lists",
  );
  // Hub pages are tabs on the page, not sidebar links.
  expect(within(nav).queryByRole("link", { name: "Users" })).not.toBeInTheDocument();
  expect(screen.getByRole("link", { name: "Player" })).toHaveAttribute("href", "/player");
  expect(screen.getByRole("link", { name: "Log out" })).toHaveAttribute("href", "/auth/logout");
  expect(screen.getByRole("link", { name: "Profile" })).toHaveAttribute("href", "/profile");
  expect(screen.getByRole("link", { name: "Devices" })).toHaveAttribute("href", "/devices");
});

test("player_off_hides_player_entry_points", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/health": HEALTH,
    "GET /api/v1/shell/flags": { body: { player_enabled: false, import_lists_enabled: false } },
  });
  renderApp("/");
  const nav = await screen.findByRole("navigation", { name: "Sidebar" });
  await waitFor(() =>
    expect(screen.queryByRole("link", { name: "Player" })).not.toBeInTheDocument(),
  );
  expect(screen.queryByRole("link", { name: "Devices" })).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Pair a player" })).not.toBeInTheDocument();
  expect(within(nav).queryByRole("link", { name: "Import Lists" })).not.toBeInTheDocument();
});

test("hide_player_preference_hides_the_player_shortcuts", async () => {
  const me = user("user");
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": {
      body: { ...me, preferences: { ...me.preferences, hide_player: true } },
    },
    "GET /api/v1/health": HEALTH,
    "GET /api/v1/shell/flags": { body: { player_enabled: true, import_lists_enabled: true } },
  });
  renderApp("/");
  await screen.findByRole("navigation", { name: "Sidebar" });
  expect(screen.queryByRole("link", { name: "Player" })).not.toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Pair a player" })).not.toBeInTheDocument();
  // Paired devices can still be managed.
  expect(screen.getByRole("link", { name: "Devices" })).toBeInTheDocument();
});

test("guest_sees_my_requests_and_request_dock", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("guest") },
    "GET /api/v1/health": HEALTH,
  });
  renderApp("/");
  const nav = await screen.findByRole("navigation", { name: "Sidebar" });
  expect(within(nav).getByRole("link", { name: "My Requests" })).toHaveAttribute(
    "href",
    "/requests",
  );
  const dock = document.getElementById("mobile-dock")!;
  expect(within(dock).getByRole("link", { name: "Requests" })).toHaveAttribute("href", "/requests");
  expect(within(dock).queryByRole("link", { name: "Movies" })).not.toBeInTheDocument();
});

test("guest_sees_decided_requests_until_opening_them", async () => {
  const request = (id: string, status: string, at: string | null) => ({
    id,
    title: `Title ${id}`,
    media_type: "movie",
    status,
    year: 2020,
    tmdb_id: null,
    tvdb_id: null,
    inserted_at: "2026-12-01T00:00:00Z",
    approved_at: status === "approved" ? at : null,
    rejected_at: status === "rejected" ? at : null,
  });
  const me = user("guest");
  const preferences = { ...me.preferences, requests_seen_at: "2026-12-10T00:00:00Z" };
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: { ...me, preferences } },
    "GET /api/v1/health": HEALTH,
    "GET /api/v1/requests/me": {
      body: [
        request("a", "approved", "2026-12-12T08:00:00Z"),
        request("b", "rejected", "2026-12-11T08:00:00Z"),
        request("c", "approved", "2026-12-09T08:00:00Z"),
        request("d", "pending", null),
      ],
    },
    "PATCH /api/v1/accounts/me/preferences": {
      body: { ...preferences, requests_seen_at: "2026-12-12T08:00:00.000Z" },
    },
  });
  const { router } = renderApp("/");
  await waitFor(() =>
    expect(document.getElementById("nav-my-requests-badge")).toHaveTextContent("2"),
  );
  const dock = document.getElementById("mobile-dock")!;
  expect(within(dock).getByRole("link", { name: "Requests 2" })).toBeInTheDocument();

  await router.navigate({ to: "/requests" });
  await waitFor(() => expect(document.getElementById("nav-my-requests-badge")).toBeNull());
  expect(calls.filter((c) => c.method === "PATCH").map((c) => c.body)).toEqual([
    { requests_seen_at: "2026-12-12T08:00:00.000Z" },
  ]);
  // The ones that were new stay marked for this visit.
  const isNew = (id: string) =>
    within(document.getElementById(`request-${id}`)!).queryByText("New") !== null;
  expect(["a", "b", "c", "d"].map(isNew)).toEqual([true, true, false, false]);
});

test("sets_the_route_title_as_elixir", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/health": HEALTH,
  });
  const { router } = renderApp("/calendar");
  await screen.findByRole("navigation", { name: "Sidebar" });
  await waitFor(() => expect(document.title).toBe("Calendar · Mydia"));
  await router.navigate({ to: "/" });
  await waitFor(() => expect(document.title).toBe("Home · Mydia"));
});

test("readonly_user_has_no_activity_link", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("readonly") },
    "GET /api/v1/health": HEALTH,
  });
  renderApp("/");
  const nav = await screen.findByRole("navigation", { name: "Sidebar" });
  expect(within(nav).getByRole("link", { name: /^Movies/ })).toBeInTheDocument();
  expect(within(nav).queryByRole("link", { name: "Activity" })).not.toBeInTheDocument();
});

const adminServer = () =>
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/health": HEALTH,
    "GET /api/v1/plugins": { body: [] },
    "GET /api/v1/plugins/sources": { body: [] },
  });

test("plugins_page_has_no_tabs", async () => {
  adminServer();
  renderApp("/admin/plugins");
  expect(await screen.findByRole("heading", { level: 1, name: "Plugins" })).toBeInTheDocument();
  expect(document.getElementById("admin-nav-plugins")).toHaveClass("menu-active");
  expect(document.getElementById("admin-page-tabs")).toBeNull();
  expect(document.getElementById("admin-page-switcher")).toBeNull();
  expect(document.title).toBe("Plugins · Mydia");
});

// Each of these pages still draws its tabs from its own copy of the page list.
test.each(["/admin/status", "/admin/users", "/admin/settings", "/admin/api-keys"])(
  "%s_has_no_plugins_tab",
  async (path) => {
    adminServer();
    renderApp(path);
    expect(await screen.findByRole("heading", { level: 1, name: "System" })).toBeInTheDocument();
    const tabs = [
      ...document.querySelectorAll('nav:not([aria-label="Sidebar"]) a[href^="/admin/"]'),
    ].map((a) => a.getAttribute("href"));
    expect(tabs).toContain("/admin/users");
    expect(tabs).not.toContain("/admin/plugins");
  },
);

test("admin_route_redirects_lower_roles_home", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    "GET /api/v1/health": HEALTH,
  });
  const { requireAuth } = await import("./auth");
  const queryClient = new QueryClient();
  const guard = requireAuth("admin");
  await expect(
    guard({ context: { queryClient }, location: { href: "/admin/users", search: {} } }),
  ).rejects.toMatchObject({ options: { to: "/" } });
});

test("applies_user_theme_and_locale", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": {
      body: {
        ...user(),
        preferences: {
          theme: "light",
          light_theme: "nord",
          dark_theme: "dracula",
          radius: "sharp",
        },
      },
    },
    "GET /api/v1/health": HEALTH,
  });
  renderApp("/");
  await screen.findByRole("navigation", { name: "Sidebar" });
  await waitFor(() => expect(document.documentElement.dataset.theme).toBe("nord"));
  expect(document.documentElement.dataset.radius).toBe("sharp");
  expect(document.documentElement.dataset.colorScheme).toBe("light");
});

class FakeEventSource {
  static last: FakeEventSource | null = null;
  url: string;
  closed = false;
  listeners = new Map<string, ((e: MessageEvent) => void)[]>();
  constructor(url: string) {
    this.url = url;
    FakeEventSource.last = this;
  }
  addEventListener(type: string, fn: (e: MessageEvent) => void) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), fn]);
  }
  close() {
    this.closed = true;
  }
  emit(type: string) {
    for (const fn of this.listeners.get(type) ?? []) {
      fn(new MessageEvent(type, { data: "{}" }));
    }
  }
}

test("live_events_invalidate_registered_topics", () => {
  vi.stubGlobal("EventSource", FakeEventSource);
  const queryClient = new QueryClient();
  const spy = vi.spyOn(queryClient, "invalidateQueries");
  registerEventInvalidations("test_topic_a", [["things"]]);
  const stop = startLiveEvents(queryClient);
  const es = FakeEventSource.last!;
  expect(es.url).toBe("/api/v1/events");

  es.emit("test_topic_a");
  expect(spy).toHaveBeenCalledWith({ queryKey: ["things"] });

  // A topic registered after the stream opened is still delivered.
  registerEventInvalidations("test_topic_b", [["others"], ["more"]]);
  es.emit("test_topic_b");
  expect(spy).toHaveBeenCalledWith({ queryKey: ["others"] });
  expect(spy).toHaveBeenCalledWith({ queryKey: ["more"] });

  spy.mockClear();
  es.emit("resync");
  expect(spy).toHaveBeenCalledWith();

  stop();
  expect(es.closed).toBe(true);
});

test("session_check_failure_shows_an_error_with_retry", async () => {
  let fail = true;
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": () => (fail ? { status: 500, body: {} } : { body: user("user") }),
    "GET /api/v1/health": HEALTH,
  });
  renderApp("/");
  expect(await screen.findByRole("alert")).toHaveTextContent("Something went wrong");
  fail = false;
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByRole("navigation", { name: "Sidebar" })).toBeInTheDocument();
});

test("restriction_and_settings_events_refresh_what_they_change", () => {
  vi.stubGlobal("EventSource", FakeEventSource);
  const queryClient = new QueryClient();
  const spy = vi.spyOn(queryClient, "invalidateQueries");
  const stop = startLiveEvents(queryClient);
  const es = FakeEventSource.last!;
  const keys = () => spy.mock.calls.map(([filters]) => (filters as { queryKey: unknown }).queryKey);

  es.emit("accounts.restrictions_changed");
  expect(keys()).toEqual(expect.arrayContaining([["library"], ["me"], ["admin", "users"]]));
  spy.mockClear();
  es.emit("settings.config_reloaded");
  expect(keys()).toEqual(expect.arrayContaining([["bootstrap"]]));
  spy.mockClear();
  es.emit("shell.flags_changed");
  expect(keys()).toEqual([["nav", "flags"]]);
  spy.mockClear();
  es.emit("settings.library_paths_changed");
  expect(keys()).toEqual(expect.arrayContaining([["library", "library-options"]]));
  stop();
});

test("download_activity_refreshes_downloads_library_and_nav_queries", () => {
  vi.stubGlobal("EventSource", FakeEventSource);
  const queryClient = new QueryClient();
  const spy = vi.spyOn(queryClient, "invalidateQueries");
  const stop = startLiveEvents(queryClient);
  const es = FakeEventSource.last!;
  const keys = () => spy.mock.calls.map(([filters]) => (filters as { queryKey: unknown }).queryKey);

  // `library.item_updated` is already wired: every library query (listing,
  // home, calendar, detail) invalidates off it.
  es.emit("library.item_updated");
  expect(keys()).toEqual(expect.arrayContaining([["library"]]));
  spy.mockClear();

  for (const topic of [
    "download.started",
    "download.updated",
    "download.completed",
    "download.failed",
    "download.imported",
  ]) {
    es.emit(topic);
    expect(keys()).toEqual(
      expect.arrayContaining([["downloads", "list"], ["nav", "downloads-active"], ["library"]]),
    );
    spy.mockClear();
  }
  stop();
});

test("running_jobs_follow_the_status_tracker_rules", async () => {
  const { visibleJobs, workerName } = await import("./navData");
  expect(workerName("Mydia.Jobs.LibraryScanner")).toBe("Library scanner");
  expect(workerName("Mydia.Jobs.HTTPHealthCheck")).toBe("Http health check");
  const now = Date.parse("2026-12-16T12:00:10Z");
  const jobs = [
    { id: 1, worker: "A", attempted_at: "2026-12-16T12:00:09Z" },
    { id: 2, worker: "B", attempted_at: "2026-12-16T12:00:05Z" },
  ];
  expect(visibleJobs(jobs, now).map((j) => j.id)).toEqual([2]);
});

test("unread_release_notes_show_a_banner_until_dismissed", async () => {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    "GET /api/v1/health": HEALTH,
    "GET /api/v1/system/changelog/notice": { body: { version: "9.1.0", older_count: 2 } },
    "POST /api/v1/system/changelog/seen": { status: 204 },
  });
  renderApp("/");
  expect(await screen.findByText(/New in Mydia v9\.1\.0/)).toHaveTextContent(
    "New in Mydia v9.1.0 and 2 earlier releases",
  );
  expect(screen.getByRole("link", { name: "See what's new" })).toHaveAttribute(
    "href",
    "/changelog",
  );
  expect(document.getElementById("user-menu-changelog")).toHaveTextContent("What's new New");
  fireEvent.click(document.getElementById("changelog-dismiss") as HTMLElement);
  await waitFor(() => expect(document.getElementById("changelog-banner")).toBeNull());
  expect(document.getElementById("user-menu-changelog")).not.toHaveTextContent("New");
  expect(calls.some((c) => c.path === "/api/v1/system/changelog/seen")).toBe(true);
});

const FEEDBACK_ON = {
  body: { player_enabled: true, import_lists_enabled: true, feedback_enabled: true },
};
const FEEDBACK = "POST /api/v1/system/feedback";

function stubFeedback(
  reply: Parameters<typeof stubApi>[0][string],
  flags: Parameters<typeof stubApi>[0][string] = FEEDBACK_ON,
) {
  return stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("guest") },
    "GET /api/v1/health": HEALTH,
    "GET /api/v1/shell/flags": flags,
    [FEEDBACK]: reply,
  });
}

async function openFeedback() {
  fireEvent.click(await screen.findByRole("button", { name: "Send feedback" }));
  return screen.findByRole("dialog", { name: "Send feedback" });
}

test("sends_feedback_from_the_account_menu", async () => {
  const calls = stubFeedback({ status: 204 });
  renderApp("/");
  const dialog = await openFeedback();
  const send = within(dialog).getByRole("button", { name: "Send feedback" });
  expect(send).toBeDisabled();
  fireEvent.click(within(dialog).getByRole("radio", { name: "Idea" }));
  fireEvent.change(within(dialog).getByLabelText("Message"), { target: { value: "Dark mode" } });
  fireEvent.change(within(dialog).getByLabelText("Contact (optional)"), {
    target: { value: " me@example.com " },
  });
  fireEvent.click(send);

  expect(await screen.findByText("Thanks, feedback sent.")).toBeInTheDocument();
  expect(screen.queryByRole("dialog", { name: "Send feedback" })).not.toBeInTheDocument();
  const sent = calls.filter((c) => c.path === "/api/v1/system/feedback");
  expect(sent.map((c) => c.body)).toEqual([
    { type: "idea", message: "Dark mode", contact: "me@example.com" },
  ]);
});

test("a_failed_feedback_keeps_the_text_and_says_why", async () => {
  stubFeedback({
    status: 429,
    body: { error: { code: "rate_limited", message: "rate limited", retry_after: 3600 } },
  });
  renderApp("/");
  const dialog = await openFeedback();
  fireEvent.click(within(dialog).getByRole("radio", { name: "Bug report" }));
  const message = within(dialog).getByLabelText("Message");
  fireEvent.change(message, { target: { value: "It broke" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Send feedback" }));

  expect(await within(dialog).findByRole("alert")).toHaveTextContent(
    "Feedback is rate limited. Try again in about 60 minutes.",
  );
  expect(message).toHaveValue("It broke");
});

test("feedback_counts_bytes_near_the_limit", async () => {
  stubFeedback({ status: 204 });
  renderApp("/");
  const dialog = await openFeedback();
  fireEvent.click(within(dialog).getByRole("radio", { name: "Question" }));
  const message = within(dialog).getByLabelText("Message");
  const send = within(dialog).getByRole("button", { name: "Send feedback" });
  fireEvent.change(message, { target: { value: "Short" } });
  expect(within(dialog).queryByText(/4096 bytes/)).not.toBeInTheDocument();
  fireEvent.change(message, { target: { value: "é".repeat(2048) } });
  expect(within(dialog).getByText("4096 / 4096 bytes")).toBeInTheDocument();
  expect(send).toBeEnabled();
  fireEvent.change(message, { target: { value: "é".repeat(2049) } });
  expect(within(dialog).getByText("4098 / 4096 bytes")).toBeInTheDocument();
  expect(send).toBeDisabled();
});

test("feedback_off_hides_the_menu_item", async () => {
  stubFeedback(
    { status: 403 },
    { body: { player_enabled: false, import_lists_enabled: true, feedback_enabled: false } },
  );
  renderApp("/");
  await screen.findByRole("navigation", { name: "Sidebar" });
  await waitFor(() =>
    expect(screen.queryByRole("link", { name: "Player" })).not.toBeInTheDocument(),
  );
  expect(screen.queryByRole("button", { name: "Send feedback" })).not.toBeInTheDocument();
});

test("feedback_takes_the_focus_and_gives_it_back", async () => {
  stubFeedback({ status: 204 });
  renderApp("/");
  const opener = await screen.findByRole("button", { name: "Send feedback" });
  const behind = opener.closest(".drawer");
  const menu = screen.getByRole("button", { name: "Account menu" });
  const dialog = await openFeedback();
  expect(within(dialog).getByRole("radio", { name: "Bug report" })).toHaveFocus();
  expect(behind).toHaveAttribute("inert");
  fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
  expect(behind).not.toHaveAttribute("inert");
  expect(menu).toHaveFocus();

  // With the mouse, focus would open the account menu again.
  menu.blur();
  fireEvent.click(opener, { detail: 1 });
  const again = await screen.findByRole("dialog", { name: "Send feedback" });
  fireEvent.click(within(again).getByRole("button", { name: "Cancel" }));
  expect(menu).not.toHaveFocus();
});

test("feedback_cannot_change_while_it_is_sent", async () => {
  let answer = () => {};
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      answer = () => {
        controller.enqueue(new TextEncoder().encode("{}"));
        controller.close();
      };
    },
  });
  stubFeedback({ status: 502, stream, contentType: "application/json" });
  renderApp("/");
  const dialog = await openFeedback();
  const type = within(dialog).getByRole("radio", { name: "Idea" });
  const message = within(dialog).getByLabelText("Message");
  const contact = within(dialog).getByLabelText("Contact (optional)");
  fireEvent.click(type);
  fireEvent.change(message, { target: { value: "Dark mode" } });
  fireEvent.click(within(dialog).getByRole("button", { name: "Send feedback" }));
  await waitFor(() => expect(message).toBeDisabled());
  expect(type).toBeDisabled();
  expect(contact).toBeDisabled();

  answer();
  await waitFor(() => expect(message).toBeEnabled());
  expect(message).toHaveValue("Dark mode");
});

test("feedback_button_follows_the_setting_live", async () => {
  vi.stubGlobal("EventSource", FakeEventSource);
  let on = true;
  stubFeedback({ status: 204 }, () => ({
    body: { player_enabled: true, import_lists_enabled: true, feedback_enabled: on },
  }));
  renderApp("/");
  await screen.findByRole("button", { name: "Send feedback" });
  on = false;
  FakeEventSource.last!.emit("shell.flags_changed");
  await waitFor(() =>
    expect(screen.queryByRole("button", { name: "Send feedback" })).not.toBeInTheDocument(),
  );

  // A change made while the stream was down is not repeated.
  on = true;
  FakeEventSource.last!.emit("error");
  FakeEventSource.last!.emit("open");
  expect(await screen.findByRole("button", { name: "Send feedback" })).toBeInTheDocument();
});
