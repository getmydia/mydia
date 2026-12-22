import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { SubtitleProvidersPage } from "./SubtitleProvidersPage";

/** Admin pages; registered under the authenticated shell. */
export const subtitlesRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/subtitle-providers",
    beforeLoad: requireAuth("admin"),
    component: SubtitleProvidersPage,
  }),
];
