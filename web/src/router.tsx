import type { QueryClient } from "@tanstack/react-query";
import {
  createRootRouteWithContext,
  createRoute,
  createRouter,
  type RouterHistory,
} from "@tanstack/react-router";
import { requireAuth } from "./app/auth";
import { RouteLoadError } from "./app/LoadError";
import { NotFound } from "./app/NotFound";
import { Root } from "./app/Root";
import { Shell } from "./app/Shell";
import { accountsAuthedRoutes, accountsRoutes } from "./features/accounts/routes";
import { collectionsRoutes } from "./features/collections/routes";
import { downloadsRoutes } from "./features/downloads/routes";
import { importListsRoutes } from "./features/import_lists/routes";
import { indexersRoutes } from "./features/indexers/routes";
import { libraryRoutes } from "./features/library/routes";
import { mediaServersRoutes } from "./features/media_servers/routes";
import { metadataRoutes } from "./features/metadata/routes";
import { onboardingRoutes } from "./features/onboarding/routes";
import { pluginsRoutes } from "./features/plugins/routes";
import { qualityRoutes } from "./features/quality/routes";
import { remoteAccessRoutes } from "./features/remote_access/routes";
import { requestsRoutes } from "./features/requests/routes";
import { settingsRoutes } from "./features/settings/routes";
import { streamingPlayRoutes, streamingRoutes } from "./features/streaming/routes";
import { subtitlesRoutes } from "./features/subtitles/routes";
import { systemRoutes } from "./features/system/routes";

export type RouterContext = { queryClient: QueryClient };

/**
 * Feature routes live in src/features/<slice>/routes.tsx; register them here.
 * Pages that need a signed-in user go under `authed` (the `Shell` layout,
 * guarded by `requireAuth()`); `/admin/*` routes also add
 * `beforeLoad: requireAuth("admin")`. Only `/auth/*`, `/setup`, `/welcome` and
 * the full-screen trailer player sit outside it.
 */
export function createAppRouter(queryClient: QueryClient, history?: RouterHistory) {
  const rootRoute = createRootRouteWithContext<RouterContext>()({
    component: Root,
    notFoundComponent: NotFound,
  });
  const authed = createRoute({
    getParentRoute: () => rootRoute,
    id: "authed",
    beforeLoad: requireAuth(),
    component: Shell,
    errorComponent: RouteLoadError,
  });
  const routeTree = rootRoute.addChildren([
    ...accountsRoutes(rootRoute),
    ...onboardingRoutes(rootRoute),
    ...streamingPlayRoutes(rootRoute),
    authed.addChildren([
      ...accountsAuthedRoutes(authed),
      ...collectionsRoutes(authed),
      ...downloadsRoutes(authed),
      ...importListsRoutes(authed),
      ...indexersRoutes(authed),
      ...libraryRoutes(authed),
      ...mediaServersRoutes(authed),
      ...metadataRoutes(authed),
      ...pluginsRoutes(authed),
      ...qualityRoutes(authed),
      ...remoteAccessRoutes(authed),
      ...requestsRoutes(authed),
      ...settingsRoutes(authed),
      ...streamingRoutes(authed),
      ...subtitlesRoutes(authed),
      ...systemRoutes(authed),
    ]),
  ]);
  return createRouter({ routeTree, context: { queryClient }, history });
}

declare module "@tanstack/react-router" {
  interface Register {
    router: ReturnType<typeof createAppRouter>;
  }
}
