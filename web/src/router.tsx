import { createRootRoute, createRouter } from "@tanstack/react-router";
import { NotFound } from "./app/NotFound";
import { Shell } from "./app/Shell";
import { systemRoutes } from "./features/system/routes";

const rootRoute = createRootRoute({ component: Shell, notFoundComponent: NotFound });

// Feature routes live in src/features/<slice>/routes.tsx; register them here.
const routeTree = rootRoute.addChildren([...systemRoutes(rootRoute)]);

export const router = createRouter({ routeTree });

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}
