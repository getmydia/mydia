import type { QueryClient } from "@tanstack/react-query";
import { type AnyRoute, createRoute, redirect } from "@tanstack/react-router";
import { meQuery, requireAuth } from "../../app/auth";
import { needsWelcome } from "../onboarding/session";
import { AdminDuplicatesPage } from "./AdminDuplicatesPage";
import { AdminStorageBackendsPage } from "./AdminStorageBackendsPage";
import { AdminTrashPage } from "./AdminTrashPage";
import { CalendarPage } from "./CalendarPage";
import { type CalendarSearch, rawCalendarSearch } from "./calendarParams";
import { DetailPage } from "./DetailPage";
import { HomePage } from "./HomePage";
import { ImportPage } from "./ImportPage";
import { ListingPage } from "./ListingPage";
import {
  type EXACT_LISTING,
  type ListingKind,
  parseParams,
  restoreSearch,
  toSearch,
} from "./listingParams";

type Ctx = {
  context: { queryClient: QueryClient };
  search: Record<string, unknown>;
  cause: string;
  location: { state: unknown };
};

/**
 * `/movies` and `/tv`. The search is normalised (defaults dropped), and
 * entering a page whose URL sets no sort or filter restores the ones saved in
 * the `library_listing` preference (`RememberedListing.restore/3`).
 */
function listingRoute(parent: AnyRoute, kind: ListingKind, path: "/movies" | "/tv") {
  return createRoute({
    getParentRoute: () => parent,
    path,
    validateSearch: (s: Record<string, unknown>) => toSearch(parseParams(s, kind)),
    beforeLoad: async ({ context, search, cause, location }: Ctx) => {
      const { exactListing } = (location.state ?? {}) as Partial<typeof EXACT_LISTING>;
      if (cause !== "enter" || exactListing) {
        return;
      }
      const me = await context.queryClient.fetchQuery(meQuery);
      const restored = restoreSearch(search, me?.preferences.library_listing, kind);
      if (restored) {
        throw redirect({ to: path, search: restored as never, replace: true });
      }
    },
    component: () => <ListingPage kind={kind} />,
  });
}

/** Library pages; registered under the authenticated shell. */
export const libraryRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/",
    // Only Home starts onboarding: a link to any other page opens that page.
    beforeLoad: async ({ context: { queryClient } }: Ctx) => {
      const me = await queryClient.fetchQuery(meQuery);
      if (me && needsWelcome(queryClient, me)) {
        throw redirect({ to: "/welcome" });
      }
    },
    component: HomePage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/import",
    component: ImportPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/review",
    beforeLoad: () => {
      throw redirect({ to: "/import" });
    },
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/calendar",
    // Bad values fall back to defaults; the page drops defaults from the links it builds.
    validateSearch: (s: Record<string, unknown>): CalendarSearch => rawCalendarSearch(s),
    component: CalendarPage,
  }),
  listingRoute(parent, "movies", "/movies"),
  listingRoute(parent, "tv", "/tv"),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/duplicates",
    beforeLoad: requireAuth("admin"),
    component: AdminDuplicatesPage,
  }),
  ...(["/media/$id", "/movies/$id", "/tv/$id"] as const).map((path) =>
    createRoute({ getParentRoute: () => parent, path, component: DetailPage }),
  ),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/storage-backends",
    beforeLoad: requireAuth("admin"),
    component: AdminStorageBackendsPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/trash",
    beforeLoad: requireAuth("admin"),
    component: AdminTrashPage,
  }),
];
