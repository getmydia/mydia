import { useQuery } from "@tanstack/react-query";
import { useRouterState } from "@tanstack/react-router";
import { type MouseEvent, type ReactNode, useEffect, useState } from "react";
import { AppLink, cx, navActive } from "../components/AppLink";
import { HeroIcon } from "../components/HeroIcon";
import { Wordmark } from "../components/Wordmark";
import { roleLabel } from "../features/accounts/messages";
import { sectionsQuery } from "../features/collections/api";
import type { PluginPageLink } from "../features/plugins/api";
import { useStartPairing } from "../features/remote_access/pairing";
import { useRequestUpdateCount } from "../features/requests/updates";
import { Hero } from "../features/small_admin/Hero";
import { HealthAlertBanner, useHealthAlerts } from "../features/system/healthAlerts";
import { useT } from "../i18n";
import { ADMIN_HUBS, hubLabel, hubLandingPath, pageForPath } from "./adminNav";
import { atLeast, canEditMedia, type User } from "./auth";
import {
  type ExecutingJob,
  JOB_SHOW_AFTER_MS,
  type NavCounts,
  pluginPagesQuery,
  type ShellFlags,
  visibleJobs,
  workerName,
} from "./navData";
import { ThemeToggle } from "./ThemeToggle";

/** The enabled plugin pages (`Plugins.list_pages/0`), for the sidebar links. */
export function useSidebarPluginPages(): PluginPageLink[] {
  return useQuery(pluginPagesQuery).data ?? [];
}

function useCurrentPath(): string {
  return useRouterState({ select: (s) => s.location.pathname });
}

/** Pairs a player from any page; pinned under the navigation so it never scrolls away. */
function PairButton() {
  const t = useT();
  const pairing = useStartPairing();
  return (
    <div className="px-3 py-2">
      <button
        type="button"
        id="sidebar-pair-button"
        className="btn btn-primary btn-block gap-2"
        disabled={pairing.isPending}
        onClick={pairing.start}
      >
        <Hero name="qr-code" className="w-5 h-5" /> {t("Pair a player")}
      </button>
    </div>
  );
}

/**
 * One sidebar link (`SidebarComponents.nav_item/1`). Badges mean "needs
 * attention" and render only above zero; library totals are plain muted
 * numbers.
 */
function NavItem({
  id,
  path,
  icon,
  label,
  exact = false,
  badge,
  badgeId,
  count,
  countId,
}: {
  id?: string;
  path: string;
  icon: string;
  label: string;
  exact?: boolean;
  badge?: number;
  badgeId?: string;
  count?: number | null;
  countId?: string;
}) {
  const active = navActive(useCurrentPath(), path, exact);
  return (
    <li>
      <AppLink
        id={id}
        to={path}
        className={cx(active && "menu-active")}
        aria-current={active ? "page" : undefined}
      >
        <HeroIcon name={icon} className="w-5 h-5" /> <span>{label}</span>{" "}
        {badge !== undefined && badge > 0 && (
          <span id={badgeId} className="badge badge-primary badge-sm">
            {badge}
          </span>
        )}{" "}
        {count !== undefined && count !== null && (
          <span id={countId} className="text-xs tabular-nums text-base-content/50">
            {count}
          </span>
        )}
      </AppLink>
    </li>
  );
}

/** A sidebar section heading (`SidebarComponents.nav_title/1`). */
function NavTitle({ id, label, action }: { id: string; label: string; action?: ReactNode }) {
  return (
    <li id={id} className="menu-title mt-4 flex flex-row items-center justify-between">
      <span>{label}</span>
      {action}
    </li>
  );
}

/**
 * The sidebar's Admin section (`AdminComponents.admin_nav/1`): one link per
 * hub, opening its first page; the hub holding the current page is active.
 */
function AdminNav({ pendingRequests, flags }: { pendingRequests: number; flags: ShellFlags }) {
  const current = pageForPath(useCurrentPath());
  const gates = { playerEnabled: flags.player_enabled };
  return (
    <>
      {ADMIN_HUBS.map((hub) => (
        <li key={hub.key}>
          <AppLink
            id={`admin-nav-${hub.key}`}
            to={hubLandingPath(hub.key, gates)}
            className={cx(current?.hub === hub.key && "menu-active")}
          >
            <HeroIcon name={hub.icon} className="w-5 h-5" /> {hubLabel(hub.key)}{" "}
            {hub.key === "administration" && pendingRequests > 0 && (
              <span className="badge badge-primary badge-sm">{pendingRequests}</span>
            )}
          </AppLink>
        </li>
      ))}
    </>
  );
}

/** The pinned sections (`@sections`), one nav item each with its count. */
function SectionItems() {
  const sections = useQuery(sectionsQuery);
  return (
    <>
      {(sections.data ?? []).map((s) => (
        <NavItem
          key={s.id}
          id={`nav-section-${s.id}`}
          path={`/sections/${s.id}`}
          icon={s.sidebar_icon || "hero-squares-2x2"}
          label={s.name}
          count={s.count}
          countId={`nav-section-count-${s.id}`}
        />
      ))}
    </>
  );
}

/**
 * The admin running-jobs line (`SidebarComponents.running_jobs/1`): one
 * collapsed row that expands into the job list, linked to Background Jobs.
 */
function RunningJobs({ jobs: executing }: { jobs: ExecutingJob[] }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const jobs = visibleJobs(executing, now);
  // Re-check when the next job reaches the show-after delay.
  const hidden = executing.length - jobs.length;
  // biome-ignore lint/correctness/useExhaustiveDependencies: a new executing list restarts the show-after timer
  useEffect(() => {
    if (hidden === 0) {
      return;
    }
    const timer = setTimeout(() => setNow(Date.now()), JOB_SHOW_AFTER_MS);
    return () => clearTimeout(timer);
  }, [hidden, executing]);
  if (jobs.length === 0) {
    return null;
  }
  return (
    <div id="sidebar-running-jobs-panel" className="px-4 py-1.5 border-t border-base-content/10">
      <button
        type="button"
        id="sidebar-running-jobs-toggle"
        aria-expanded={open}
        aria-controls="sidebar-running-jobs"
        onClick={() => setOpen((o) => !o)}
        className="flex w-full items-center gap-2 rounded-lg px-2 py-1 text-sm font-medium hover:bg-base-200 transition-colors"
      >
        <span className="loading loading-spinner loading-xs text-primary"></span>{" "}
        <span className="flex-1 text-left">
          {t.nt("%{count} job running", "%{count} jobs running", jobs.length)}
        </span>{" "}
        <HeroIcon
          id="sidebar-running-jobs-chevron"
          name="hero-chevron-up"
          className={cx("w-3 h-3 opacity-60 transition-transform", open && "rotate-180")}
        />
      </button>
      <AppLink
        id="sidebar-running-jobs"
        to="/admin/jobs"
        className={cx(
          open ? "block" : "hidden",
          "mt-1 bg-base-200 rounded-lg p-2 hover:bg-base-100 transition-colors",
        )}
      >
        <ul className="text-xs opacity-70 space-y-0.5">
          {jobs.slice(0, 3).map((job) => (
            <li key={job.id} className="truncate">
              {workerName(job.worker)}
            </li>
          ))}
          {jobs.length > 3 && (
            <li className="text-primary">{t("+%{count} more...", { count: jobs.length - 3 })}</li>
          )}
        </ul>
      </AppLink>
    </div>
  );
}

/** `User.display_label/1`. */
function displayName(user: User): string {
  return user.display_name || user.username || user.email || "";
}

/**
 * The account chip pinned to the bottom of the sidebar
 * (`SidebarComponents.account_menu/1`). Its menu opens upward and holds the
 * personal pages, the theme switcher, What's new, Send feedback and Log out.
 *
 * SIMPLIFIED(shell): Elixir also shows "Install app" (PWA, hidden until the
 * browser offers it); the SPA has no PWA.
 */
function AccountMenu({
  me,
  flags,
  unreadNotes,
  onFeedback,
}: {
  me: User;
  flags: ShellFlags;
  unreadNotes: boolean;
  onFeedback: (e: MouseEvent) => void;
}) {
  const t = useT();
  const current = useCurrentPath();
  const name = displayName(me);
  return (
    <div
      id="sidebar-account"
      className="px-2 pt-2 pb-[calc(0.5rem+env(safe-area-inset-bottom,0px))] border-t border-base-content/10"
    >
      <div className="dropdown dropdown-top w-full">
        {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
        <div
          id="sidebar-user-menu"
          tabIndex={0}
          role="button"
          aria-label={t("Account menu")}
          className="btn btn-ghost w-full justify-start gap-3 h-auto py-2"
        >
          <div className="avatar avatar-placeholder">
            <div className="bg-neutral text-neutral-content rounded-full w-8 overflow-hidden">
              {me.avatar_url ? (
                <img src={me.avatar_url} alt={t("Avatar")} className="w-full h-full object-cover" />
              ) : (
                <span className="text-xs">{name.slice(0, 2).toUpperCase()}</span>
              )}
            </div>
          </div>{" "}
          <div className="flex-1 min-w-0 text-left">
            <div className="text-sm font-medium truncate">{name}</div>{" "}
            <div className="text-xs opacity-60 capitalize">{roleLabel(t, me.role)}</div>
          </div>{" "}
          <HeroIcon name="hero-chevron-up-down" className="w-4 h-4 opacity-60" />
        </div>

        <div
          // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors Elixir markup (UI parity)
          tabIndex={0}
          className="dropdown-content z-50 mb-2 w-full rounded-box bg-base-200 p-2 shadow-lg"
        >
          <div className="px-3 py-2">
            <div className="text-sm font-semibold truncate">{name}</div>{" "}
            {me.email && <div className="text-xs text-base-content/60 truncate">{me.email}</div>}
          </div>

          <ul className="menu w-full p-0">
            <li>
              <AppLink
                id="user-menu-profile"
                to="/profile"
                className={cx(navActive(current, "/profile") && "menu-active")}
              >
                <HeroIcon name="hero-user-circle" className="w-4 h-4" /> {t("Profile")}
              </AppLink>
            </li>
            <li>
              <AppLink
                id="user-menu-integrations"
                to="/integrations"
                className={cx(navActive(current, "/integrations") && "menu-active")}
              >
                <HeroIcon name="hero-puzzle-piece" className="w-4 h-4" /> {t("Integrations")}
              </AppLink>
            </li>
            {flags.player_enabled && (
              <li>
                <AppLink
                  id="user-menu-devices"
                  to="/devices"
                  className={cx(navActive(current, "/devices") && "menu-active")}
                >
                  <HeroIcon name="hero-device-phone-mobile" className="w-4 h-4" /> {t("Devices")}
                </AppLink>
              </li>
            )}
          </ul>

          <div className="my-1 border-t border-base-content/10"></div>

          <div className="flex items-center justify-between gap-2 px-3 py-1.5">
            <span className="text-sm">{t("Theme")}</span> <ThemeToggle id="theme-toggle-account" />
          </div>

          <ul className="menu w-full p-0">
            <li>
              <AppLink id="user-menu-changelog" to="/changelog">
                <HeroIcon name="hero-sparkles" className="w-4 h-4" /> {t("What's new")}{" "}
                {unreadNotes && <span className="badge badge-primary badge-xs">{t("New")}</span>}
              </AppLink>
            </li>
            {flags.feedback_enabled && (
              <li>
                <button type="button" id="user-menu-feedback" onClick={onFeedback}>
                  <HeroIcon name="hero-chat-bubble-left-right" className="w-4 h-4" />{" "}
                  {t("Send feedback")}
                </button>
              </li>
            )}
          </ul>

          <div className="my-1 border-t border-base-content/10"></div>

          <ul className="menu w-full p-0">
            <li>
              {/* A server route: it clears the session cookie and redirects. */}
              <a href="/auth/logout" className="text-error">
                <HeroIcon name="hero-arrow-right-on-rectangle" className="w-4 h-4" /> {t("Log out")}
              </a>
            </li>
          </ul>
        </div>
      </div>
    </div>
  );
}

/**
 * The sidebar of Elixir's `Layouts.app/1`: brand and Player button, the
 * navigation by role (Library for everyone, Acquisition for editors, the
 * Admin hubs for admins), the running-jobs line and the account chip.
 *
 * Admins also get the fatal health alert banner above the navigation
 * (`health_alert_banner/1`, from `Mydia.Health.Alerts`).
 */
export function Sidebar({
  me,
  counts,
  flags,
  pluginPages = [],
  unreadNotes = false,
  onFeedback,
}: {
  me: User;
  counts: NavCounts;
  flags: ShellFlags;
  pluginPages?: PluginPageLink[];
  unreadNotes?: boolean;
  onFeedback: (e: MouseEvent) => void;
}) {
  const t = useT();
  const admin = atLeast(me.role, "admin");
  const health = useHealthAlerts(admin);
  const requestUpdates = useRequestUpdateCount();
  // The user can take the player shortcuts out (Profile, "Hide the player").
  const showPlayer = flags.player_enabled && me.preferences?.hide_player !== true;
  return (
    <aside className="flex flex-col w-64 h-full bg-base-300">
      <div
        id="sidebar-brand"
        className="px-4 pb-4 pt-[calc(1rem+env(safe-area-inset-top,0px))] border-b border-base-300"
      >
        <div className="flex items-center justify-between">
          <div className="flex items-center gap-2">
            <img src="/images/logo.svg" alt="" className="w-8 h-8" />
            <h1 className="flex items-center">
              <span className="sr-only">Mydia</span> <Wordmark className="h-7 w-auto" />
            </h1>
          </div>
          {showPlayer && (
            <a
              id="sidebar-player-link"
              href="/player"
              className="btn btn-soft btn-primary btn-sm gap-1.5 rounded-full"
              title={t("Open Player")}
            >
              <HeroIcon name="hero-play-solid" className="w-4 h-4" />{" "}
              <span className="text-sm font-semibold">{t("Player")}</span>
            </a>
          )}
        </div>
      </div>

      <HealthAlertBanner alerts={health.alerts} now={health.now} />

      <nav aria-label={t("Sidebar")} className="flex-1 min-h-0 overflow-y-auto">
        <ul className="menu w-full space-y-1 px-2 pt-4 pb-6">
          <NavItem id="nav-home" path="/" icon="hero-home" label={t("Home")} exact />
          <NavItem id="nav-discover" path="/discover" icon="hero-sparkles" label={t("Discover")} />
          {me.role === "guest" && (
            <NavItem
              id="nav-my-requests"
              path="/requests"
              icon="hero-queue-list"
              label={t("My Requests")}
              exact
              badge={requestUpdates}
              badgeId="nav-my-requests-badge"
            />
          )}

          <NavTitle
            id="nav-title-library"
            label={t("Library")}
            action={
              <AppLink
                id="nav-add-section"
                to="/sections/new"
                className="btn btn-ghost btn-xs btn-square"
                aria-label={t("Add section")}
                title={t("Add section")}
              >
                <HeroIcon name="hero-plus" className="w-4 h-4" />
              </AppLink>
            }
          />
          <NavItem
            path="/movies"
            icon="hero-film"
            label={t("Movies")}
            count={counts.movies ?? 0}
            countId="nav-movie-count"
          />
          <NavItem
            path="/tv"
            icon="hero-tv"
            label={t("TV Shows")}
            count={counts.tv ?? 0}
            countId="nav-tv-count"
          />
          <SectionItems />
          <NavItem path="/collections" icon="hero-folder" label={t("Collections")} />
          <NavItem path="/calendar" icon="hero-calendar" label={t("Calendar")} />

          {pluginPages.map((page) => (
            <NavItem
              key={page.slug}
              id={`plugin-nav-${page.slug}`}
              path={`/plugins/${page.slug}`}
              icon={page.icon}
              label={page.title}
            />
          ))}

          {canEditMedia(me.role) && (
            <>
              <NavTitle id="nav-title-acquisition" label={t("Acquisition")} />
              <NavItem path="/search" icon="hero-magnifying-glass" label={t("Search")} />
              <NavItem
                path="/downloads"
                icon="hero-arrow-down-tray"
                label={t("Downloads")}
                badge={counts.downloads}
                badgeId="nav-downloads-badge"
              />
              <NavItem
                path="/import"
                icon="hero-inbox-stack"
                label={t("Import")}
                badge={counts.imports}
                badgeId="nav-import-badge"
              />
              {admin && flags.import_lists_enabled && (
                <NavItem
                  id="nav-import-lists"
                  path="/admin/import-lists"
                  icon="hero-arrow-down-on-square-stack"
                  label={t("Import Lists")}
                />
              )}
              <NavItem path="/activity" icon="hero-clock" label={t("Activity")} />
            </>
          )}

          {admin && (
            <>
              <NavTitle id="nav-title-admin" label={t("Admin")} />
              <AdminNav pendingRequests={counts.requests} flags={flags} />
            </>
          )}
        </ul>
        {/* Bottom fade, so a list cut off by the footer reads as one that continues. */}
        <div
          id="sidebar-nav-fade"
          aria-hidden="true"
          className="pointer-events-none sticky bottom-0 -mt-6 h-6 bg-gradient-to-t from-base-300"
        ></div>
      </nav>

      {admin && <RunningJobs jobs={counts.jobs} />}

      {showPlayer && <PairButton />}

      <AccountMenu me={me} flags={flags} unreadNotes={unreadNotes} onFeedback={onFeedback} />
    </aside>
  );
}
