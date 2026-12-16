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
  for (const label of ["Home", "Movies", "TV Shows", "Calendar", "Activity"]) {
    expect(within(nav).getByRole("link", { name: label })).toBeInTheDocument();
  }
  expect(within(nav).queryByText("Admin")).not.toBeInTheDocument();
  expect(within(nav).queryByRole("link", { name: "Users" })).not.toBeInTheDocument();
});

test("sidebar_shows_admin_group_for_admin", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/health": HEALTH,
  });
  renderApp("/");
  const nav = await screen.findByRole("navigation", { name: "Sidebar" });
  expect(within(nav).getByText("Admin")).toBeInTheDocument();
  const links = {
    Dashboard: "/admin/dashboard",
    Users: "/admin/users",
    "API Keys": "/admin/api-keys",
    Settings: "/admin/settings",
    "Library Paths": "/admin/library-paths",
    "Subtitle Providers": "/admin/subtitle-providers",
    Storage: "/admin/storage-backends",
    Clients: "/admin/clients",
    Indexers: "/admin/indexers",
    "Path Mappings": "/admin/path-mappings",
    "Media Servers": "/admin/media-servers",
    "Release Blacklist": "/admin/release-blacklist",
    "Import Lists": "/admin/import-lists",
    Trash: "/admin/trash",
    Status: "/admin/status",
  };
  for (const [label, href] of Object.entries(links)) {
    expect(within(nav).getByRole("link", { name: label })).toHaveAttribute("href", href);
  }
  expect(screen.getByRole("link", { name: "Log out" })).toHaveAttribute("href", "/auth/logout");
  expect(screen.getByRole("link", { name: "Profile" })).toHaveAttribute("href", "/profile");
});

test("readonly_user_has_no_activity_link", async () => {
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("readonly") },
    "GET /api/v1/health": HEALTH,
  });
  renderApp("/");
  const nav = await screen.findByRole("navigation", { name: "Sidebar" });
  expect(within(nav).getByRole("link", { name: "Movies" })).toBeInTheDocument();
  expect(within(nav).queryByRole("link", { name: "Activity" })).not.toBeInTheDocument();
});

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
        preferences: { theme: "light", light_theme: "nord", dark_theme: "dracula", radius: "sharp" },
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
    for (const fn of this.listeners.get(type) ?? []) fn(new MessageEvent(type, { data: "{}" }));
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
  es.emit("settings.library_paths_changed");
  expect(keys()).toEqual(expect.arrayContaining([["library", "library-options"]]));
  stop();
});
