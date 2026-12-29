import { useQueryClient } from "@tanstack/react-query";
import { Outlet, useNavigate, useRouter, useRouterState } from "@tanstack/react-router";
import { type MouseEvent, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { AppLink, cx, navActive } from "../components/AppLink";
import { FlashGroup, flash } from "../components/Flash";
import { HeroIcon } from "../components/HeroIcon";
import { Wordmark } from "../components/Wordmark";
import { PairingModal } from "../features/remote_access/PairingModal";
import { PairingContext } from "../features/remote_access/pairing";
import { useRequestUpdateCount } from "../features/requests/updates";
import { FeedbackModal } from "../features/system/FeedbackModal";
import { useT } from "../i18n";
import { type User, useMe } from "./auth";
import { ChangelogBanner, useChangelogNotice } from "./changelogNotice";
import { useLiveEvents } from "./events";
import { LoadError } from "./LoadError";
import { useNavCounts, useShellFlags } from "./navData";
import { Sidebar, useSidebarPluginPages } from "./Sidebar";
import { ThemeToggle } from "./ThemeToggle";

/** One link of the mobile dock (Elixir `Layouts.dock_link/1`). */
function DockLink({
  path,
  current,
  icon,
  label,
  exact = false,
  badge = 0,
}: {
  path: string;
  current: string;
  icon: string;
  label: string;
  exact?: boolean;
  badge?: number;
}) {
  const active = navActive(current, path, exact);
  return (
    <AppLink
      to={path}
      data-dock-link=""
      data-active={active ? "true" : undefined}
      className={cx(
        "flex flex-col items-center justify-center flex-1 min-w-0 sm:flex-none sm:min-w-[52px] py-1.5 rounded-xl",
        "transition-[color,opacity] duration-300 ease-in-out relative z-10",
        active ? "text-primary opacity-100" : "opacity-50 hover:opacity-80",
      )}
    >
      <HeroIcon name={icon} className="size-5" />{" "}
      <span className="text-xs mt-0.5 max-w-full truncate">{label}</span>{" "}
      {badge > 0 && (
        <span className="badge badge-primary badge-xs absolute top-0.5 left-1/2 ml-1">{badge}</span>
      )}
    </AppLink>
  );
}

/**
 * The mobile navigation dock (Elixir `Layouts.mobile_dock/1`), below `lg`.
 * The indicator is `position: fixed` from the active link's measured box, as
 * the `DockNav` hook places it, and follows resizes.
 */
function MobileDock({ me, current }: { me: User; current: string }) {
  const t = useT();
  const requestUpdates = useRequestUpdateCount();
  const nav = useRef<HTMLElement>(null);
  const indicator = useRef<HTMLDivElement>(null);
  const moved = useRef(false);

  // biome-ignore lint/correctness/useExhaustiveDependencies: re-measure the dock indicator whenever the active link changes
  useLayoutEffect(() => {
    const move = (animate: boolean) => {
      const el = indicator.current;
      const active = nav.current?.querySelector<HTMLElement>("[data-dock-link][data-active]");
      if (!el) {
        return;
      }
      if (!active) {
        el.style.opacity = "0";
        return;
      }
      const rect = active.getBoundingClientRect();
      if (!animate) {
        el.style.transition = "none";
      }
      el.style.left = `${rect.left}px`;
      el.style.top = `${rect.top}px`;
      el.style.width = `${rect.width}px`;
      el.style.height = `${rect.height}px`;
      el.style.opacity = "1";
      if (!animate) {
        void el.offsetHeight;
        el.style.transition = "";
      }
    };
    move(moved.current);
    moved.current = true;
    const onResize = () => move(false);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [current]);

  return (
    <nav
      id="mobile-dock"
      ref={nav}
      className={[
        "lg:hidden fixed z-50 left-3 right-3",
        "bottom-[calc(0.75rem+env(safe-area-inset-bottom,0px))]",
        "flex items-center justify-around",
        "rounded-2xl px-1 py-2",
        "transition-[opacity,visibility] duration-200 ease-out",
        "bg-base-100/60 backdrop-blur-3xl backdrop-saturate-150",
        "border border-white/20",
        "shadow-[0_8px_32px_rgba(0,0,0,0.12),inset_0_1px_0_rgba(255,255,255,0.2)]",
      ].join(" ")}
    >
      <div
        id="dock-indicator"
        ref={indicator}
        className="fixed rounded-xl bg-primary/10 pointer-events-none transition-all duration-300 ease-in-out"
        style={{ opacity: 0 }}
      ></div>

      <DockLink path="/" current={current} icon="hero-home" label={t("Home")} exact />
      <DockLink path="/discover" current={current} icon="hero-sparkles" label={t("Discover")} />
      {me.role === "guest" ? (
        <DockLink
          path="/requests"
          current={current}
          icon="hero-queue-list"
          label={t("Requests")}
          badge={requestUpdates}
        />
      ) : (
        <>
          <DockLink path="/movies" current={current} icon="hero-film" label={t("Movies")} />
          <DockLink path="/tv" current={current} icon="hero-tv" label={t("TV")} />
          <DockLink
            path="/downloads"
            current={current}
            icon="hero-arrow-down-tray"
            label={t("Downloads")}
          />
        </>
      )}
    </nav>
  );
}

/**
 * The authenticated layout (Elixir `Layouts.app/1`): sidebar (a drawer below
 * `lg`), mobile header and dock, page outlet, flash toasts and the
 * live-update stream. Rendered only under `requireAuth`.
 */
export function Shell() {
  const t = useT();
  const me = useMe();
  const flags = useShellFlags();
  const counts = useNavCounts(me.data?.role);
  const pluginPages = useSidebarPluginPages();
  const navigate = useNavigate();
  const router = useRouter();
  const queryClient = useQueryClient();
  const href = useRouterState({ select: (s) => s.location.href });
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const changelogNotice = useChangelogNotice(pathname);
  useLiveEvents();

  // Each LiveView mount reloads the navigation counts; so does each
  // navigation here (the first load fetches them anyway).
  const firstPath = useRef(true);
  // biome-ignore lint/correctness/useExhaustiveDependencies: invalidate the nav counts on each navigation, as each LiveView mount reloads them
  useEffect(() => {
    if (firstPath.current) {
      firstPath.current = false;
      return;
    }
    void queryClient.invalidateQueries({ queryKey: ["nav"] });
  }, [pathname, queryClient]);

  // The shell outlives page changes, so an open drawer would stay over the page
  // the user just chose. Listening to the router rather than to `pathname` also
  // closes it for a link to the current page.
  const drawer = useRef<HTMLInputElement>(null);
  useEffect(
    () =>
      router.subscribe("onBeforeNavigate", () => {
        if (drawer.current) {
          drawer.current.checked = false;
        }
      }),
    [router],
  );

  // The dialogs live here because the drawer and the page can both go away
  // under it.
  const [pairing, setPairing] = useState(false);
  const openPairing = useCallback(() => {
    if (drawer.current) {
      drawer.current.checked = false;
    }
    setPairing(true);
  }, []);
  const closePairing = useCallback(() => setPairing(false), []);
  const [feedback, setFeedback] = useState(false);
  const refocusMenu = useRef(false);
  const openFeedback = useCallback((e: MouseEvent) => {
    if (drawer.current) {
      drawer.current.checked = false;
    }
    // Focus on the account menu opens it, so it returns there only for someone
    // who opened the dialog with the keyboard (a click without a count).
    refocusMenu.current = e.detail === 0;
    setFeedback(true);
  }, []);
  const closeFeedback = useCallback(() => setFeedback(false), []);
  // The page behind the dialog is inert, so this waits until it no longer is.
  // The menu's own items cannot take the focus while it is closed.
  useEffect(() => {
    if (!feedback && refocusMenu.current) {
      refocusMenu.current = false;
      document.getElementById("sidebar-user-menu")?.focus();
    }
  }, [feedback]);
  const pairingNotice = useCallback((text: string) => flash("info", text), []);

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
    if (redirected.current) {
      return;
    }
    redirected.current = true;
    void navigate({ to: "/auth/login", search: { next: href } });
  }, [signedOut, navigate, href]);

  if (!me.data) {
    return me.isError ? <LoadError retry={() => void me.refetch()} busy={me.isFetching} /> : null;
  }
  return (
    <PairingContext value={openPairing}>
      <div className="drawer lg:drawer-open" inert={feedback}>
        <input id="main-drawer" ref={drawer} type="checkbox" className="drawer-toggle" />

        <div className="drawer-content flex flex-col">
          <header
            id="mobile-header"
            className="lg:hidden sticky top-0 z-30 navbar pt-[calc(0.5rem+env(safe-area-inset-top,0px))] bg-base-300/95 backdrop-blur border-b border-base-content/10"
          >
            <div className="flex-none">
              <label htmlFor="main-drawer" className="btn btn-square btn-ghost">
                <HeroIcon name="hero-bars-3" className="w-6 h-6" />
              </label>
            </div>
            <div className="flex-1 flex items-center gap-2">
              <img src="/images/logo.svg" alt="" className="w-7 h-7" />
              <h1 className="flex items-center">
                <span className="sr-only">Mydia</span> <Wordmark className="h-6 w-auto" />
              </h1>
            </div>
            <div className="flex-none">
              <ThemeToggle />
            </div>
          </header>

          <main className="flex-1 px-3 pt-3 sm:px-4 sm:pt-4 md:px-6 md:pt-6 lg:p-8 pb-[calc(6rem+env(safe-area-inset-bottom,0px))]">
            <ChangelogBanner notice={changelogNotice} />
            <Outlet />
          </main>
          <MobileDock me={me.data} current={pathname} />
        </div>

        <div className="drawer-side z-40">
          <label
            htmlFor="main-drawer"
            aria-label={t("Close sidebar")}
            className="drawer-overlay"
          ></label>
          <Sidebar
            me={me.data}
            counts={counts}
            flags={flags}
            pluginPages={pluginPages}
            unreadNotes={changelogNotice !== null}
            onFeedback={openFeedback}
          />
        </div>
      </div>

      {/* Keyed by account: another tab can change who is signed in, and a claim pairs to its owner. */}
      <PairingModal
        key={me.data.id}
        open={pairing}
        onClose={closePairing}
        onNotice={pairingNotice}
      />
      {feedback && <FeedbackModal onClose={closeFeedback} />}
      <FlashGroup />
    </PairingContext>
  );
}
