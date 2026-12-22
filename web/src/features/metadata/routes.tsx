import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { DiscoverPage } from "./DiscoverPage";
import { type DiscoverSearch, discoverSearch } from "./discoverParams";

/** `/discover` (any signed-in user); registered under the authenticated shell. */
export const metadataRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/discover",
    // Unknown values fall back to their defaults, which are left out of the URL.
    validateSearch: (s: Record<string, unknown>): DiscoverSearch => discoverSearch(s),
    component: DiscoverPage,
  }),
];
