import createClient from "openapi-fetch";
import type { paths } from "./schema";

/**
 * The only way the SPA talks to the server. Use it with TanStack Query.
 *
 * Same-origin ("/"), spelled as an absolute origin because `Request` (which
 * openapi-fetch builds) rejects relative URLs outside a browser, e.g. in
 * Vitest. `fetch` is resolved per call so tests can stub `globalThis.fetch`.
 */
export const api = createClient<paths>({
  baseUrl: globalThis.location?.origin ?? "http://localhost",
  fetch: (request) => globalThis.fetch(request),
});
