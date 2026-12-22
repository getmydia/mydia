import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { AdminImportListsPage } from "./AdminImportListsPage";

/** Admin import lists page; registered under the authenticated shell. */
export const importListsRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/import-lists",
    beforeLoad: requireAuth("admin"),
    component: AdminImportListsPage,
  }),
];
