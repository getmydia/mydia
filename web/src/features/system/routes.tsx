import { createRoute, type AnyRoute } from "@tanstack/react-router";
import { HealthPage } from "./HealthPage";

export const systemRoutes = (parent: AnyRoute) => [
  createRoute({ getParentRoute: () => parent, path: "/", component: HealthPage }),
];
