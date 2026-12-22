import { Outlet, useRouterState } from "@tanstack/react-router";
import { useEffect } from "react";
import { getLocale, resolveLocale, setLocale, useT } from "../i18n";
import { useBootstrap, useMe } from "./auth";
import { applyTheme, setCustomThemes } from "./theme";
import { useRouteTitle } from "./title";

/**
 * The root layout: applies the interface language and theme from the
 * signed-in user's preferences (or the defaults when signed out), and the
 * route's document title.
 */
export function Root() {
  useT(); // re-render on a locale change, so the title follows it
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  useRouteTitle(pathname, getLocale());
  const me = useMe();
  const bootstrap = useBootstrap();
  const prefs = me.data?.preferences;
  const instanceDefault = bootstrap.data?.default_locale ?? "en";
  const preference =
    typeof prefs?.interface_language === "string" ? prefs.interface_language : "auto";

  useEffect(() => {
    const browser = typeof navigator !== "undefined" ? navigator.languages : [];
    const locale = resolveLocale({ preference, browser, instanceDefault });
    void setLocale(locale);
    document.documentElement.lang = locale.replace("_", "-");
  }, [preference, instanceDefault]);

  useEffect(() => {
    applyTheme(prefs ?? {}, prefs ? "user" : "default");
  }, [prefs]);

  const customThemes = bootstrap.data?.custom_themes;
  useEffect(() => {
    if (customThemes) {
      setCustomThemes(customThemes);
    }
  }, [customThemes]);

  return <Outlet />;
}
