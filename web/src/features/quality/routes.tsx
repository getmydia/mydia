import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { CustomFormatsPage } from "./CustomFormatsPage";
import { QualityProfilesPage } from "./QualityProfilesPage";

/** Admin quality profiles and custom formats pages; registered under the authenticated shell. */
export const qualityRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/quality",
    beforeLoad: requireAuth("admin"),
    component: QualityProfilesPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/custom-formats",
    beforeLoad: requireAuth("admin"),
    component: CustomFormatsPage,
  }),
];
