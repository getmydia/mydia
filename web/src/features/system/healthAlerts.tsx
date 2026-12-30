import { queryOptions, useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { AppLink } from "../../components/AppLink";
import { HeroIcon } from "../../components/HeroIcon";
import { type t as translate, useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";

/**
 * The fatal health alerts admins see (`Mydia.Health.Alerts`): the banner above
 * the sidebar navigation (`SidebarComponents.health_alert_banner/1`) and the
 * card at the top of Home (`HealthComponents.fatal_alerts_card/1`). The server
 * pushes every change of the list on `system.health_alerts`.
 */
export type HealthAlert = components["schemas"]["HealthAlert"];

/** Under `nav`, so the shell refetches it on navigation as each LiveView mount reads `Alerts.current/0`. */
export const healthAlertsQuery = queryOptions({
  queryKey: ["nav", "health-alerts"],
  queryFn: async (): Promise<HealthAlert[]> => {
    const { data, error } = await api.GET("/api/v1/system/health-alerts");
    if (error || !data) {
      throw new Error("could not load health alerts", { cause: error });
    }
    return data.alerts;
  },
});

registerEventInvalidations("system.health_alerts", [healthAlertsQuery.queryKey]);

const MINUTE_MS = 60_000;

/**
 * The alerts, and the clock their durations are measured to. As Elixir's
 * `health_alerts_now`, a minute tick moves it, since an unchanged alert list
 * would otherwise never re-render and "for 10m" would stick.
 */
export function useHealthAlerts(enabled: boolean): { alerts: HealthAlert[]; now: number } {
  const alerts = useQuery({ ...healthAlertsQuery, enabled });
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!enabled) {
      return;
    }
    const timer = setInterval(() => setNow(Date.now()), MINUTE_MS);
    return () => clearInterval(timer);
  }, [enabled]);
  return { alerts: (enabled && alerts.data) || [], now };
}

type T = typeof translate;

/** `HealthAlertText.title/1`: the title by alert key, else the server's own. */
export function alertTitle(t: T, alert: HealthAlert): string {
  switch (alert.key.split(":")[0]) {
    case "built_in_blocked":
      return t("Downloads stopped: the built-in client is blocked");
    case "vpn_down":
      return t("The built-in VPN is not working");
    case "vpn_config_moved":
      return t("VPN settings in the YAML file are ignored");
    case "built_in_low_disk":
      return t("Downloads paused: low disk space");
    case "all_download_clients_down":
      return t("Every download client is unreachable");
    case "all_indexers_down":
      return t("Every indexer is failing");
    case "https_certificate":
      return t("Mydia could not get its HTTPS certificate");
    case "library_root_missing":
      return t("A library folder is missing");
    default:
      return alert.title;
  }
}

/** `HealthAlertText.duration/2`: how long the alert has lasted, at least a minute. */
export function alertDuration(t: T, alert: HealthAlert, now: number): string {
  const seconds = Math.trunc((now - Date.parse(alert.since)) / 1000);
  const minutes = Math.max(Math.floor((seconds + 59) / 60), 1);
  if (minutes < 60) {
    return t("for %{count}m", { count: minutes });
  }
  if (minutes < 48 * 60) {
    return t("for %{count}h", { count: Math.floor(minutes / 60) });
  }
  return t("for %{count}d", { count: Math.floor(minutes / (24 * 60)) });
}

/**
 * The sidebar banner: one alert links to the page that fixes it; several
 * collapse into a count that links to Home, which lists them all.
 */
export function HealthAlertBanner({ alerts, now }: { alerts: HealthAlert[]; now: number }) {
  const t = useT();
  const [only] = alerts;
  if (!only) {
    return null;
  }
  return (
    <div id="sidebar-health-alert" className="px-2 pt-3">
      {alerts.length === 1 ? (
        <AppLink
          to={only.fix_path}
          className="alert alert-error alert-soft items-start gap-2 p-3 text-sm hover:brightness-95 transition"
        >
          <HeroIcon name="hero-exclamation-triangle" className="w-5 h-5 shrink-0" />
          <span className="flex flex-col gap-0.5">
            <span className="font-semibold leading-snug">{alertTitle(t, only)}</span>
            <span className="opacity-70">{alertDuration(t, only, now)}</span>
          </span>
        </AppLink>
      ) : (
        <AppLink
          to="/"
          className="alert alert-error alert-soft items-center gap-2 p-3 text-sm hover:brightness-95 transition"
        >
          <HeroIcon name="hero-exclamation-triangle" className="w-5 h-5 shrink-0" />
          <span className="font-semibold leading-snug">
            {t.nt(
              "%{count} problem needs attention",
              "%{count} problems need attention",
              alerts.length,
            )}
          </span>
        </AppLink>
      )}
    </div>
  );
}

/** The card at the top of Home: every alert with its detail, duration and a link to the fix. */
export function FatalAlertsCard({ alerts, now }: { alerts: HealthAlert[]; now: number }) {
  const t = useT();
  if (alerts.length === 0) {
    return null;
  }
  return (
    <section
      id="home-health-alerts"
      className="card bg-base-100 border border-error/40 shadow-sm mb-6 md:mb-8"
      aria-labelledby="home-health-alerts-title"
    >
      <div className="card-body gap-3 p-4 md:p-6">
        <h2
          id="home-health-alerts-title"
          className="flex items-center gap-2 text-lg font-semibold text-error"
        >
          <HeroIcon name="hero-exclamation-triangle" className="w-5 h-5" />
          {t.nt(
            "%{count} problem is stopping Mydia from working",
            "%{count} problems are stopping Mydia from working",
            alerts.length,
          )}
        </h2>
        <ul className="divide-y divide-base-content/10">
          {alerts.map((alert, index) => (
            <li
              key={alert.key}
              id={`home-health-alert-${index}`}
              className="flex flex-col sm:flex-row sm:items-center gap-3 py-3 first:pt-0 last:pb-0"
            >
              <div className="flex-1 min-w-0">
                <p className="font-medium">
                  {alertTitle(t, alert)}
                  <span className="text-sm font-normal text-base-content/60">
                    {" "}
                    · {alertDuration(t, alert, now)}
                  </span>
                </p>
                {alert.detail && (
                  <p className="text-sm text-base-content/70 break-words">
                    {serverText(alert.detail)}
                  </p>
                )}
              </div>
              <AppLink
                to={alert.fix_path}
                className="btn btn-sm btn-error btn-outline self-start sm:self-center shrink-0"
              >
                {t("Fix")} <HeroIcon name="hero-arrow-right" className="w-4 h-4" />
              </AppLink>
            </li>
          ))}
        </ul>
      </div>
    </section>
  );
}
