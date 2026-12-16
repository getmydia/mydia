import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { AdminIndexersPage } from "./AdminIndexersPage";
import { SearchPage } from "./SearchPage";

export type SearchSearch = { q?: string };

export function searchSearch(raw: Record<string, unknown>): SearchSearch {
  const q = typeof raw.q === "string" ? raw.q.trim() : "";
  return q ? { q } : {};
}

/** The media search page (any signed-in user) and the admin indexers page. */
export const indexersRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/search",
    validateSearch: (search: Record<string, unknown>) => searchSearch(search),
    component: SearchPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/indexers",
    beforeLoad: requireAuth("admin"),
    component: AdminIndexersPage,
  }),
];
