import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { ActivityPage, type ActivitySearch, activitySearch } from "./ActivityPage";
import { AdminErrorsPage } from "./AdminErrorsPage";
import { AdminJobsPage } from "./AdminJobsPage";
import { ChangelogPage } from "./ChangelogPage";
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
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/status",
    beforeLoad: requireAuth("admin"),
    component: StatusPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/jobs",
    beforeLoad: requireAuth("admin"),
    component: AdminJobsPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/errors",
    beforeLoad: requireAuth("admin"),
    component: AdminErrorsPage,
  }),
  createRoute({ getParentRoute: () => parent, path: "/changelog", component: ChangelogPage }),
];
