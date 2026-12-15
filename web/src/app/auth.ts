import { type QueryClient, queryOptions, useQuery } from "@tanstack/react-query";
import { redirect } from "@tanstack/react-router";
import { api } from "../api/client";
import type { components } from "../api/schema";

export type User = components["schemas"]["User"];
export type Role = components["schemas"]["Role"];
export type Bootstrap = components["schemas"]["Bootstrap"];

/** Elixir `@role_hierarchy`: guest < readonly < user < admin. */
const RANK: Record<Role, number> = { guest: 0, readonly: 1, user: 2, admin: 3 };

export function atLeast(role: Role | undefined, min: Role): boolean {
  return role !== undefined && RANK[role] >= RANK[min];
}

/** `user` or `admin` (Elixir `Authorization.can_update_media?/1`). */
export const canEditMedia = (role: Role | undefined) => atLeast(role, "user");

export const meQuery = queryOptions({
  queryKey: ["me"],
  queryFn: async (): Promise<User | null> => {
    const { data, error, response } = await api.GET("/api/v1/accounts/me");
    if (response.status === 401) return null;
    if (error || !data) throw new Error("could not load the signed-in user", { cause: error });
    return data;
  },
  retry: false,
  staleTime: 30_000,
});

export const bootstrapQuery = queryOptions({
  queryKey: ["bootstrap"],
  queryFn: async (): Promise<Bootstrap> => {
    const { data, error } = await api.GET("/api/v1/accounts/bootstrap");
    if (error || !data) throw new Error("could not load bootstrap", { cause: error });
    return data;
  },
  staleTime: 60_000,
});

/** The signed-in user, or `null` when signed out (a 401). */
export function useMe() {
  return useQuery(meQuery);
}

export function useBootstrap() {
  return useQuery(bootstrapQuery);
}

/** Stores the user a sign-in or setup returned, so guards see it at once. */
export function signedIn(queryClient: QueryClient, user: User) {
  queryClient.setQueryData(meQuery.queryKey, user);
  queryClient.setQueryData<Bootstrap | undefined>(bootstrapQuery.queryKey, (b) =>
    b ? { ...b, needs_setup: false } : b,
  );
}

/**
 * Where to go after signing in: `next` when it is a same-site path,
 * otherwise home. `//host` and `/\host` are other sites to a browser.
 */
export function safeNext(next: unknown): string {
  return typeof next === "string" && /^\/(?![/\\])/.test(next) ? next : "/";
}

type GuardArgs = {
  context: { queryClient: QueryClient };
  location: { href: string; search: unknown };
};

/**
 * A route `beforeLoad` guard. Anonymous visitors go to `/setup` while no user
 * exists, otherwise to `/auth/login?next=<path>`; users below `minRole` go
 * home. Returns `{ me }` into the route context.
 */
export function requireAuth(minRole?: Role) {
  return async ({ context, location }: GuardArgs): Promise<{ me: User }> => {
    const { queryClient } = context;
    const me = await queryClient.fetchQuery(meQuery);
    if (!me) {
      const bootstrap = await queryClient.fetchQuery(bootstrapQuery);
      if (bootstrap.needs_setup) throw redirect({ to: "/setup" });
      const error = (location.search as { error?: unknown } | undefined)?.error;
      throw redirect({
        to: "/auth/login",
        search: { next: location.href, ...(typeof error === "string" ? { error } : {}) },
      });
    }
    if (minRole && !atLeast(me.role, minRole)) throw redirect({ to: "/" });
    return { me };
  };
}
