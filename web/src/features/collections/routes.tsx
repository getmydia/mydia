import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { parseParams, toSearch } from "../library/listingParams";
import { CollectionPage } from "./CollectionPage";
import { CollectionsPage } from "./CollectionsPage";
import { NewSectionPage } from "./NewSectionPage";
import { SectionPage } from "./SectionPage";
import { SmartSpacePage } from "./SmartSpacePage";

/** Collections and sidebar sections; registered under the authenticated shell. */
export const collectionsRoutes = (parent: AnyRoute) => [
  createRoute({ getParentRoute: () => parent, path: "/collections", component: CollectionsPage }),
  createRoute({
    getParentRoute: () => parent,
    path: "/collections/$id",
    // `?edit=true` opens the edit dialog (the collection cards' pencil).
    validateSearch: (s: Record<string, unknown>): { edit?: boolean } =>
      s.edit === true || s.edit === "true" ? { edit: true } : {},
    component: CollectionPage,
  }),
  createRoute({ getParentRoute: () => parent, path: "/sections/new", component: NewSectionPage }),
  createRoute({
    getParentRoute: () => parent,
    path: "/sections/$id",
    // The `/movies` listing's search, filters and sort (no library filter).
    validateSearch: (s: Record<string, unknown>) =>
      toSearch({ ...parseParams(s, "movies"), library: null }),
    component: SectionPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/smart-space",
    beforeLoad: requireAuth("admin"),
    validateSearch: (s: Record<string, unknown>): { tab?: "kept" } =>
      s.tab === "kept" ? { tab: "kept" } : {},
    component: SmartSpacePage,
  }),
];
