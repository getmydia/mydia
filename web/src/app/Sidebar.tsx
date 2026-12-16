import { useQuery } from "@tanstack/react-query";
import { useRouter, useRouterState } from "@tanstack/react-router";
import type { MouseEvent, ReactNode } from "react";
import { api } from "../api/client";
import { AddSectionButton, SidebarSections } from "../features/collections/SidebarSections";
import type { PluginPageLink } from "../features/plugins/api";
import { Icon, isIconName } from "../features/system/icons";
import { useT } from "../i18n";
import { RequireRole } from "./RequireRole";
import { type User, canEditMedia } from "./auth";

/** Library counts shown beside Movies and TV Shows; absent means no count. */
export type SidebarCounts = { movies?: number; tv?: number };

/**
 * The count source the Shell passes to the Sidebar: the movies and shows the
 * user can see. Under the `library` key, so library events refresh it.
 */
export function useSidebarCounts(): SidebarCounts {
  const counts = useQuery({
    queryKey: ["library", "counts"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/library/counts");
      if (error || !data) throw new Error("could not load library counts", { cause: error });
      return data;
    },
    staleTime: 30_000,
  });
  return counts.data ? { movies: counts.data.movies, tv: counts.data.tv_shows } : {};
}

/** The enabled plugin pages (`Plugins.list_pages/0`), for the sidebar links. */
export function useSidebarPluginPages(): PluginPageLink[] {
  const pages = useQuery({
    queryKey: ["plugins", "pages"],
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/plugins/pages");
      if (!response.ok || error || !data) throw new Error("could not load plugin pages", { cause: error });
      return data;
    },
    staleTime: 30_000,
  });
  return pages.data ?? [];
}

function pageIcon(icon: string): string {
  return icon.startsWith("hero-") ? icon.slice(5) : icon;
}

/**
 * A client-side link to any path, registered as a route or not (admin pages
 * arrive in later tasks). Modified clicks keep the browser's behaviour.
 */
function NavLink({
  to,
  exact = false,
  id,
  className,
  children,
}: {
  to: string;
  exact?: boolean;
  id?: string;
  className?: string;
  children: ReactNode;
}) {
  const router = useRouter();
  const pathname = useRouterState({ select: (s) => s.location.pathname });
  const active = exact ? pathname === to : pathname === to || pathname.startsWith(`${to}/`);
  const onClick = (e: MouseEvent<HTMLAnchorElement>) => {
    if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
    e.preventDefault();
    void router.navigate({ href: to });
  };
  return (
    <a
      id={id}
      href={to}
      onClick={onClick}
      className={[className, active && "menu-active"].filter(Boolean).join(" ") || undefined}
      aria-current={active ? "page" : undefined}
    >
      {children}
    </a>
  );
}

function Item({ to, label, count, exact }: { to: string; label: string; count?: number; exact?: boolean }) {
  return (
    <li>
      <NavLink to={to} exact={exact}>
        <span>{label}</span>
        {count !== undefined && (
          <span className="text-xs tabular-nums text-base-content/50" aria-hidden="true">
            {count}
          </span>
        )}
      </NavLink>
    </li>
  );
}

function displayName(user: User): string {
  return user.display_name || user.username || user.email || "";
}

export function Sidebar({
  me,
  counts = {},
  pluginPages = [],
}: {
  me: User;
  counts?: SidebarCounts;
  pluginPages?: PluginPageLink[];
}) {
  const t = useT();
  const name = displayName(me);
  return (
    <aside className="flex h-full w-64 flex-col bg-base-300">
      <div id="sidebar-brand" className="flex items-center gap-2 border-b border-base-300 px-4 pt-4 pb-4">
        <img src="/images/logo.svg" alt="" className="h-8 w-8" />
        <span className="font-display text-2xl font-semibold">Mydia</span>
      </div>

      <nav aria-label="Sidebar" className="min-h-0 flex-1 overflow-y-auto">
        <ul className="menu w-full space-y-1 px-2 pt-4 pb-6">
          <Item to="/" label={t("Home")} exact />
          <Item to="/discover" label={t("Discover")} />
          <li id="nav-title-library" className="menu-title mt-4 flex flex-row items-center justify-between">
            <span>{t("Library")}</span>
            <AddSectionButton Link={NavLink} />
          </li>
          <Item to="/movies" label={t("Movies")} count={counts.movies} />
          <Item to="/tv" label={t("TV Shows")} count={counts.tv} />
          <SidebarSections Link={NavLink} />
          <Item to="/collections" label={t("Collections")} />
          <Item to="/calendar" label={t("Calendar")} />
          {pluginPages.map((page) => {
            const icon = pageIcon(page.icon);
            return (
              <li key={page.slug}>
                <NavLink id={`plugin-nav-${page.slug}`} to={`/plugins/${page.slug}`}>
                  {isIconName(icon) && <Icon name={icon} className="h-4 w-4" />}
                  <span>{page.title}</span>
                </NavLink>
              </li>
            );
          })}
          {canEditMedia(me.role) && (
            <>
              <li className="menu-title mt-4">
                <span>{t("Acquisition")}</span>
              </li>
              <Item to="/search" label={t("Search")} />
              <Item to="/downloads" label={t("Downloads")} />
              <Item to="/import" label={t("Import")} />
              <Item to="/activity" label={t("Activity")} />
            </>
          )}
          <RequireRole min="admin">
            <li className="menu-title mt-4">
              <span>{t("Admin")}</span>
            </li>
            <Item to="/admin/dashboard" label={t("Dashboard")} />
            <Item to="/admin/users" label={t("Users")} />
            <Item to="/admin/api-keys" label={t("API Keys")} />
            <Item to="/admin/settings" label={t("Settings")} />
            <Item to="/admin/library-paths" label={t("Library Paths")} />
            <Item to="/admin/subtitle-providers" label={t("Subtitle Providers")} />
            <Item to="/admin/storage-backends" label={t("Storage")} />
            <Item to="/admin/clients" label={t("Clients")} />
            <Item to="/admin/indexers" label={t("Indexers")} />
            <Item to="/admin/path-mappings" label={t("Path Mappings")} />
            <Item to="/admin/media-servers" label={t("Media Servers")} />
            <Item to="/admin/release-blacklist" label={t("Release Blacklist")} />
            <Item to="/admin/import-lists" label={t("Import Lists")} />
            <Item to="/admin/trash" label={t("Trash")} />
            <Item to="/admin/quality" label={t("Quality")} />
            <Item to="/admin/custom-formats" label={t("Custom Formats")} />
            <Item to="/admin/smart-space" label={t("Smart Space")} />
            <Item to="/admin/duplicates" label={t("Duplicates")} />
            <Item to="/admin/remote-access" label={t("Remote Access")} />
            <Item to="/admin/status" label={t("Status")} />
            <Item to="/admin/plugins" label={t("Plugins")} />
          </RequireRole>
        </ul>
      </nav>

      <div id="sidebar-account" className="border-t border-base-content/10 px-2 pt-2 pb-2">
        <div className="dropdown dropdown-top w-full">
          <div
            id="sidebar-user-menu"
            tabIndex={0}
            role="button"
            aria-label={t("Account menu")}
            className="btn btn-ghost h-auto w-full justify-start gap-3 py-2"
          >
            <div className="avatar avatar-placeholder">
              <div className="w-8 rounded-full bg-neutral text-neutral-content">
                <span className="text-xs">{name.slice(0, 2).toUpperCase()}</span>
              </div>
            </div>
            <div className="min-w-0 flex-1 text-left">
              <div className="truncate text-sm font-medium">{name}</div>
              <div className="text-xs capitalize opacity-60">{me.role}</div>
            </div>
          </div>
          <div tabIndex={0} className="dropdown-content z-50 mb-2 w-full rounded-box bg-base-200 p-2 shadow-lg">
            <ul className="menu w-full p-0">
              <li>
                <NavLink id="user-menu-profile" to="/profile">
                  {t("Profile")}
                </NavLink>
              </li>
              <li>
                <NavLink id="user-menu-integrations" to="/integrations">
                  {t("Integrations")}
                </NavLink>
              </li>
              <li>
                <NavLink id="user-menu-devices" to="/devices">
                  {t("Devices")}
                </NavLink>
              </li>
              <li>
                {/* A server route: it clears the session cookie and redirects. */}
                <a href="/auth/logout" className="text-error">
                  {t("Log out")}
                </a>
              </li>
            </ul>
          </div>
        </div>
      </div>
    </aside>
  );
}
