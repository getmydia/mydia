import { cleanup, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { clearFlash } from "../components/Flash";
import { BOOTSTRAP, renderApp, stubApi, user } from "../test/app";

afterEach(() => {
  vi.unstubAllGlobals();
  clearFlash("error");
});

const server = (player_enabled: boolean, role: "admin" | "user" = "admin", extra = {}) =>
  stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user(role) },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/shell/flags": {
      body: { player_enabled, import_lists_enabled: true, feedback_enabled: true },
    },
    ...extra,
  });

const PLAY = "/play/movie/00000000-0000-4000-8000-000000000001";

test.each(["/devices", "/admin/dashboard", "/admin/remote-access", PLAY])(
  "player_off_sends_%s_home",
  async (path) => {
    server(false);
    const { router } = renderApp(path);
    await waitFor(() => expect(router.state.location.pathname).toBe("/"));
    expect(await screen.findByText("The player is disabled on this server.")).toBeInTheDocument();
  },
);

test("player_on_opens_the_players_pages", async () => {
  server(true);
  const { router } = renderApp("/devices");
  expect(await screen.findByRole("heading", { level: 1, name: /Devices/ })).toBeInTheDocument();
  expect(router.state.location.pathname).toBe("/devices");
});

const tabs = () =>
  [...document.querySelectorAll("#admin-page-tabs a")].map((a) => a.getAttribute("href"));

// Each of these pages has its own copy of the hub's tabs.
test.each(["/admin/status", "/admin/settings", "/admin/users", "/admin/api-keys"])(
  "player_off_hides_the_player_tabs_on_%s",
  async (path) => {
    server(true);
    renderApp(path);
    await waitFor(() => expect(tabs()).toContain("/admin/dashboard"));
    expect(tabs()).toContain("/admin/remote-access");
    cleanup();

    server(false);
    renderApp(path);
    await waitFor(() => expect(tabs()).toContain("/admin/users"));
    await waitFor(() => expect(tabs()).not.toContain("/admin/dashboard"));
    expect(tabs()).not.toContain("/admin/remote-access");
  },
);
