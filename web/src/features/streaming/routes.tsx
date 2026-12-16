import { type AnyRoute, createRoute } from "@tanstack/react-router";
import { PlayPage } from "./PlayPage";

/** The play page; registered under the authenticated shell. */
export const streamingRoutes = (parent: AnyRoute) => [
  createRoute({ getParentRoute: () => parent, path: "/play/$type/$id", component: PlayPage }),
];
