import { type QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { RouterProvider } from "@tanstack/react-router";
import { useEffect } from "react";
import { setUnauthorizedHandler } from "./api/client";
import { meQuery } from "./app/auth";
import type { createAppRouter } from "./router";

/**
 * The SPA: query client and router. A 401 from any call while signed in
 * means the session ended, so `me` is refetched (and the Shell sends the
 * user to sign in).
 */
export function App({
  router,
  queryClient,
}: {
  router: ReturnType<typeof createAppRouter>;
  queryClient: QueryClient;
}) {
  useEffect(() => {
    setUnauthorizedHandler(() => {
      if (queryClient.getQueryData(meQuery.queryKey)) {
        void queryClient.invalidateQueries({ queryKey: meQuery.queryKey });
      }
    });
    return () => setUnauthorizedHandler(null);
  }, [queryClient]);

  return (
    <QueryClientProvider client={queryClient}>
      <RouterProvider router={router} />
    </QueryClientProvider>
  );
}
