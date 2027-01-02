import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { CustomFormatsPage } from "./CustomFormatsPage";
import { QualityPage } from "./QualityPage";
import { QualityProfilesPage } from "./QualityProfilesPage";

/** The quality guide, and the profile and custom format editors; registered under the authenticated shell. */
export const qualityRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/quality",
    beforeLoad: requireAuth("admin"),
    component: QualityPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/quality/profiles",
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
