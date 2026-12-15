import { Outlet } from "@tanstack/react-router";
import { useEffect } from "react";
import { resolveLocale, setLocale } from "../i18n";
import { useBootstrap, useMe } from "./auth";
import { applyTheme } from "./theme";

/**
 * The root layout: applies the interface language and theme from the
 * signed-in user's preferences (or the defaults when signed out).
 */
export function Root() {
  const me = useMe();
  const bootstrap = useBootstrap();
  const prefs = me.data?.preferences;
  const instanceDefault = bootstrap.data?.default_locale ?? "en";
  const preference = typeof prefs?.interface_language === "string" ? prefs.interface_language : "auto";

  useEffect(() => {
    const browser = typeof navigator !== "undefined" ? navigator.languages : [];
    const locale = resolveLocale({ preference, browser, instanceDefault });
    void setLocale(locale);
    document.documentElement.lang = locale.replace("_", "-");
  }, [preference, instanceDefault]);

  useEffect(() => {
    applyTheme(prefs ?? {});
  }, [prefs]);

  return <Outlet />;
}
