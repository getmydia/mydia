import { QueryClient } from "@tanstack/react-query";
import { createMemoryHistory } from "@tanstack/react-router";
import { render } from "@testing-library/react";
import { vi } from "vitest";
import { App } from "../main-app";
import { createAppRouter } from "../router";

/** A recorded API call: method, path (with query) and parsed JSON body. */
export type Call = { method: string; path: string; body: unknown; headers: Headers };

type Reply =
  { status?: number; body?: unknown } | ((call: Call) => { status?: number; body?: unknown });

/**
 * Stubs `fetch` with a table keyed by `"<METHOD> <pathname>"`. A value that is
 * an array is consumed in order (the last one repeats). Unknown routes are 404.
 */
export function stubApi(routes: Record<string, Reply | Reply[]>) {
  const calls: Call[] = [];
  const used = new Map<string, number>();
  const fetchMock = vi.fn(async (input: Request | string | URL) => {
    const request = input instanceof Request ? input : new Request(String(input));
    const url = new URL(request.url);
    const text = request.method === "GET" ? "" : await request.text();
    const call: Call = {
      method: request.method,
      path: url.pathname + url.search,
      body: text ? JSON.parse(text) : undefined,
      headers: request.headers,
    };
    calls.push(call);
    const key = `${request.method} ${url.pathname}`;
    let entry = routes[key];
    if (Array.isArray(entry)) {
      const n = used.get(key) ?? 0;
      used.set(key, n + 1);
      entry = entry[Math.min(n, entry.length - 1)];
    }
    const reply = typeof entry === "function" ? entry(call) : (entry ?? { status: 404, body: {} });
    return new Response(reply.body === undefined ? null : JSON.stringify(reply.body), {
      status: reply.status ?? 200,
      headers: { "content-type": "application/json" },
    });
  });
  vi.stubGlobal("fetch", fetchMock);
  return calls;
}

export const BOOTSTRAP = {
  needs_setup: false,
  local_enabled: true,
  oidc_enabled: false,
  passkeys_available: false,
  default_locale: "en",
  locales: ["en", "es", "pt_BR", "sr", "cnr"],
};

export function user(role: "guest" | "readonly" | "user" | "admin" = "admin") {
  return {
    id: "00000000-0000-4000-8000-000000000001",
    username: "admin",
    email: "admin@example.com",
    display_name: null,
    role,
    auth_type: "local",
    has_totp: false,
    passkey_count: 0,
    inserted_at: "2026-12-15T00:00:00Z",
    last_login_at: null,
    preferences: { interface_language: "auto", theme: "system" },
  };
}

export const UNAUTHORIZED = {
  status: 401,
  body: { error: "Unauthorized", message: "You must be logged in to access this resource" },
};

/** Renders the whole SPA (router, guards, shell) at `path`. */
export function renderApp(path: string) {
  const queryClient = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const router = createAppRouter(queryClient, createMemoryHistory({ initialEntries: [path] }));
  render(<App router={router} queryClient={queryClient} />);
  return { router, queryClient };
}
