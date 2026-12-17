import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { AdminClientsPage } from "./AdminClientsPage";
import { AdminPathMappingsPage } from "./AdminPathMappingsPage";
import { AdminReleaseBlacklistPage } from "./AdminReleaseBlacklistPage";
import { DownloadsPage } from "./DownloadsPage";
import { validateQueueSearch } from "./queueSearch";

/** Downloads queue and the admin downloads configuration pages; registered under the authenticated shell. */
export const downloadsRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/downloads",
    validateSearch: validateQueueSearch,
    component: DownloadsPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/clients",
    beforeLoad: requireAuth("admin"),
    component: AdminClientsPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/path-mappings",
    beforeLoad: requireAuth("admin"),
    component: AdminPathMappingsPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/release-blacklist",
    beforeLoad: requireAuth("admin"),
    component: AdminReleaseBlacklistPage,
  }),
];
