import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { ActivityPage, type ActivitySearch, activitySearch } from "./ActivityPage";
import { AdminJobsPage } from "./AdminJobsPage";
import { StatusPage } from "./StatusPage";

/** The activity feed (any signed-in user) and the admin status page; registered under the authenticated shell. */
export const systemRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/activity",
    // Unknown values fall back to `all`, which is left out of the URL.
    validateSearch: (s: Record<string, unknown>): ActivitySearch => activitySearch(s),
    component: ActivityPage,
  }),
  createRoute({ getParentRoute: () => parent, path: "/admin/status", beforeLoad: requireAuth("admin"), component: StatusPage }),
  createRoute({ getParentRoute: () => parent, path: "/admin/jobs", beforeLoad: requireAuth("admin"), component: AdminJobsPage }),
];
