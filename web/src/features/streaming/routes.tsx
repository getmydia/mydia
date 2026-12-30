import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requirePlayer } from "../../app/player";
import { AdminDashboardPage } from "./AdminDashboardPage";
import { PlayPage } from "./PlayPage";

/** The admin dashboard; registered under the authenticated shell. */
export const streamingRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/dashboard",
    beforeLoad: requirePlayer("admin"),
    component: AdminDashboardPage,
  }),
];

/**
 * The play page. Elixir's `PlaybackLive.Show` is a fixed full-screen page without the app shell,
 * so it hangs off the root route and guards itself with `requirePlayer()`.
 */
export const streamingPlayRoutes = (root: AnyRoute) => [
  createRoute({
    getParentRoute: () => root,
    path: "/play/$type/$id",
    beforeLoad: requirePlayer(),
    component: PlayPage,
  }),
];
