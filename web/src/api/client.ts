import createClient from "openapi-fetch";
import type { paths } from "./schema";

/** The `me` endpoint: its own 401 means "signed out" and is not reported. */
const ME_PATH = "/api/v1/accounts/me";

let onUnauthorized: (() => void) | null = null;

/**
 * Called on any 401 except `GET /me`'s (the app invalidates the `me` query,
 * so a session that expired mid-use falls back to the sign-in page).
 */
export function setUnauthorizedHandler(handler: (() => void) | null) {
  onUnauthorized = handler;
}

/**
 * The only way the SPA talks to the server. Use it with TanStack Query.
 *
 * Same-origin ("/"), spelled as an absolute origin because `Request` (which
 * openapi-fetch builds) rejects relative URLs outside a browser, e.g. in
 * Vitest. `fetch` is resolved per call so tests can stub `globalThis.fetch`.
 * Every request carries `x-mydia-csrf: 1`, which the server requires on
 * cookie-authenticated writes.
 */
export const api = createClient<paths>({
  baseUrl: globalThis.location?.origin ?? "http://localhost",
  fetch: (request) => globalThis.fetch(request),
  headers: { "x-mydia-csrf": "1" },
});

api.use({
  onResponse({ request, response }) {
    if (response.status === 401 && new URL(request.url).pathname !== ME_PATH) {
      onUnauthorized?.();
    }
    return undefined;
  },
});
