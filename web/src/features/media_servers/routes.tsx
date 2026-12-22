import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { MediaServersPage } from "./MediaServersPage";

export const mediaServersRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/media-servers",
    beforeLoad: requireAuth("admin"),
    component: MediaServersPage,
  }),
];
