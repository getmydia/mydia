import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { requireAuth } from "../../app/auth";
import { AdminPluginsPage } from "./AdminPluginsPage";
import { IntegrationsPage } from "./IntegrationsPage";
import { PluginActivityPage } from "./PluginActivityPage";
import { PluginPage } from "./PluginPage";

/** Admin plugin management, Integrations (`/integrations`) and plugin page hosts (`/plugins/:slug`). */
export const pluginsRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/plugins",
    validateSearch: (s: Record<string, unknown>): { plugin?: string } => ({
      plugin: typeof s.plugin === "string" ? s.plugin : undefined,
    }),
    beforeLoad: requireAuth("admin"),
    component: AdminPluginsPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/integrations",
    component: IntegrationsPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/plugins/$slug",
    component: PluginPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/plugins/$slug/activity",
    component: PluginActivityPage,
  }),
];
