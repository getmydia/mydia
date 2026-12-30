import { screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { t } from "../../i18n";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";
import { alertDuration, alertTitle, type HealthAlert } from "./healthAlerts";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const HEALTH = { body: { status: "ok", version: "0.1.0" } };
const ago = (minutes: number) => new Date(Date.now() - minutes * 60_000).toISOString();

const vpn: HealthAlert = {
  key: "vpn_down",
  title: "The built-in VPN is not working",
  detail: "The VPN tunnel is down. Torrents are stopped until it returns.",
  since: ago(90),
  fix_path: "/admin/settings#vpn-settings-row",
};
const indexers: HealthAlert = {
  key: "all_indexers_down",
  title: "Every indexer is failing",
  detail: null,
  // Half a minute short of 12: alertDuration rounds up, so a slow run must
  // still read "for 12m".
  since: ago(11.5),
  fix_path: "/admin/indexers",
};

function routes(role: "admin" | "user", alerts: HealthAlert[]) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user(role) },
    "GET /api/v1/health": HEALTH,
    "GET /api/v1/system/health-alerts": { body: { alerts } },
  };
}

test("sidebar_banner_links_a_single_alert_to_its_fix_with_the_duration", async () => {
  stubApi(routes("admin", [vpn]));
  renderApp("/admin/trash");
  const banner = await waitFor(
    () => {
      const el = document.getElementById("sidebar-health-alert");
      expect(el).not.toBeNull();
      return el!;
    },
    { timeout: 5000 },
  );
  const link = within(banner).getByRole("link");
  expect(link).toHaveAttribute("href", "/admin/settings#vpn-settings-row");
  expect(within(link).getByText("The built-in VPN is not working")).toBeInTheDocument();
  expect(within(link).getByText("for 1h")).toBeInTheDocument();
});

test("sidebar_banner_collapses_several_alerts_into_a_count_linking_home", async () => {
  stubApi(routes("admin", [vpn, indexers]));
  renderApp("/admin/trash");
  const banner = await waitFor(
    () => {
      const el = document.getElementById("sidebar-health-alert");
      expect(el).not.toBeNull();
      return el!;
    },
    { timeout: 5000 },
  );
  const link = within(banner).getByRole("link", { name: "2 problems need attention" });
  expect(link).toHaveAttribute("href", "/");
});

test("non_admins_never_ask_for_alerts_and_see_no_banner", async () => {
  const calls = stubApi(routes("user", [vpn]));
  renderApp("/activity");
  await screen.findByRole("navigation", { name: "Sidebar" });
  expect(document.getElementById("sidebar-health-alert")).toBeNull();
  expect(calls.some((call) => call.path.startsWith("/api/v1/system/health-alerts"))).toBe(false);
});

test("home_card_lists_every_alert_with_detail_duration_and_fix_link", async () => {
  stubApi(routes("admin", [vpn, indexers]));
  renderApp("/");
  const card = await waitFor(
    () => {
      const el = document.getElementById("home-health-alerts");
      expect(el).not.toBeNull();
      return el!;
    },
    { timeout: 5000 },
  );
  expect(within(card).getByText("2 problems are stopping Mydia from working")).toBeInTheDocument();
  const first = document.getElementById("home-health-alert-0")!;
  expect(within(first).getByText(/The built-in VPN is not working/)).toBeInTheDocument();
  expect(
    within(first).getByText("The VPN tunnel is down. Torrents are stopped until it returns."),
  ).toBeInTheDocument();
  expect(within(first).getByRole("link", { name: /Fix/ })).toHaveAttribute(
    "href",
    "/admin/settings#vpn-settings-row",
  );
  const second = document.getElementById("home-health-alert-1")!;
  expect(within(second).getByText(/for 12m/)).toBeInTheDocument();
  expect(within(second).getByRole("link", { name: /Fix/ })).toHaveAttribute(
    "href",
    "/admin/indexers",
  );
});

test("titles_translate_by_key_and_unknown_keys_keep_the_servers_title", () => {
  const at = (key: string, title = "Server title"): HealthAlert => ({ ...vpn, key, title });
  expect(alertTitle(t, at("library_root_missing:abc"))).toBe("A library folder is missing");
  expect(alertTitle(t, at("built_in_low_disk"))).toBe("Downloads paused: low disk space");
  expect(alertTitle(t, at("https_certificate"))).toBe("Mydia could not get its HTTPS certificate");
  expect(alertTitle(t, at("something_new"))).toBe("Server title");
});

test("duration_is_at_least_a_minute_then_minutes_hours_and_days", () => {
  const now = Date.parse("2026-12-18T12:00:00Z");
  const since = (seconds: number): HealthAlert => ({
    ...vpn,
    since: new Date(now - seconds * 1000).toISOString(),
  });
  expect(alertDuration(t, since(0), now)).toBe("for 1m");
  expect(alertDuration(t, since(61), now)).toBe("for 2m");
  expect(alertDuration(t, since(59 * 60), now)).toBe("for 59m");
  expect(alertDuration(t, since(3 * 3600), now)).toBe("for 3h");
  expect(alertDuration(t, since(47 * 3600), now)).toBe("for 47h");
  expect(alertDuration(t, since(72 * 3600), now)).toBe("for 3d");
});
