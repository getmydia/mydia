import { Outlet, useNavigate, useRouterState } from "@tanstack/react-router";
import { useEffect, useRef } from "react";
import { useT } from "../i18n";
import { useMe } from "./auth";
import { LoadError } from "./LoadError";
import { useLiveEvents } from "./events";
import { Sidebar, useSidebarCounts, useSidebarPluginPages } from "./Sidebar";

/**
 * The authenticated layout: sidebar (a drawer below `lg`), page outlet and
 * the live-update stream. Rendered only under `requireAuth`.
 */
export function Shell() {
  const t = useT();
  const me = useMe();
  const counts = useSidebarCounts();
  const pluginPages = useSidebarPluginPages();
  const navigate = useNavigate();
  const href = useRouterState({ select: (s) => s.location.href });
  useLiveEvents();

  // The session ended mid-use (a 401 invalidated `me`): back to sign-in,
  // once, with the page the user was on (the location changes while the
  // navigation is pending).
  const signedOut = me.isSuccess && me.data === null;
  const redirected = useRef(false);
  useEffect(() => {
    if (!signedOut) {
      redirected.current = false;
      return;
    }
    if (redirected.current) return;
    redirected.current = true;
    void navigate({ to: "/auth/login", search: { next: href } });
  }, [signedOut, navigate, href]);

  if (!me.data) {
    return me.isError ? <LoadError retry={() => void me.refetch()} busy={me.isFetching} /> : null;
  }
  return (
    <div className="drawer lg:drawer-open min-h-screen bg-base-200 text-base-content">
      <input id="main-drawer" type="checkbox" className="drawer-toggle" />
      <div className="drawer-content flex flex-col">
        <header
          id="mobile-header"
          className="navbar sticky top-0 z-30 border-b border-base-content/10 bg-base-300/95 backdrop-blur lg:hidden"
        >
          <div className="flex-none">
            <label htmlFor="main-drawer" className="btn btn-square btn-ghost" aria-label={t("Open sidebar")}>
              <svg viewBox="0 0 24 24" className="h-6 w-6" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
                <path strokeLinecap="round" strokeLinejoin="round" d="M3.75 6.75h16.5M3.75 12h16.5m-16.5 5.25h16.5" />
              </svg>
            </label>
          </div>
          <div className="flex flex-1 items-center gap-2">
            <img src="/images/logo.svg" alt="" className="h-7 w-7" />
            <span className="font-display text-xl font-semibold">Mydia</span>
          </div>
        </header>
        <main className="flex-1 px-3 pt-3 pb-6 sm:px-4 sm:pt-4 md:px-6 md:pt-6 lg:p-8">
          <Outlet />
        </main>
      </div>
      <div className="drawer-side z-40">
        <label htmlFor="main-drawer" aria-label={t("Close sidebar")} className="drawer-overlay" />
        <Sidebar me={me.data} counts={counts} pluginPages={pluginPages} />
      </div>
    </div>
  );
}
