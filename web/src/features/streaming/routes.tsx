import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { AdminDashboardPage } from "./AdminDashboardPage";
import { PlayPage } from "./PlayPage";

/** The play page; registered under the authenticated shell. */
export const streamingRoutes = (parent: AnyRoute) => [
  createRoute({ getParentRoute: () => parent, path: "/play/$type/$id", component: PlayPage }),
  createRoute({ getParentRoute: () => parent, path: "/admin/dashboard", beforeLoad: requireAuth("admin"), component: AdminDashboardPage }),
];
