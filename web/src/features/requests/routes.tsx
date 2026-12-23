import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { AdminRequestsPage } from "./AdminRequestsPage";
import { RequestsPage } from "./RequestsPage";

/** User and admin media requests pages; registered under the authenticated shell. */
export const requestsRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/requests",
    component: RequestsPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/requests",
    beforeLoad: requireAuth("admin"),
    component: AdminRequestsPage,
  }),
];
