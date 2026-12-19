import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { LibraryPathsPage } from "./LibraryPathsPage";
import { SettingsPage } from "./SettingsPage";

/** Admin pages; registered under the authenticated shell. */
export const settingsRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/settings",
    beforeLoad: requireAuth("admin"),
    component: SettingsPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/library-paths",
    beforeLoad: requireAuth("admin"),
    component: LibraryPathsPage,
  }),
];
