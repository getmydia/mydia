import type { QueryClient } from "@tanstack/react-query";
import { type AnyRoute, createRoute, redirect } from "@tanstack/react-router";
import { bootstrapQuery, meQuery, type Role, requireAuth } from "../../app/auth";
import { AdminApiKeysPage } from "./AdminApiKeysPage";
import { AdminUsersPage } from "./AdminUsersPage";
import { LoginPage } from "./LoginPage";
import { ProfilePage } from "./ProfilePage";
import { SetupPage } from "./SetupPage";
import { TotpPage } from "./TotpPage";

type Ctx = { context: { queryClient: QueryClient } };

const ROLES: Role[] = ["guest", "readonly", "user", "admin"];
const str = (v: unknown) => (typeof v === "string" && v !== "" ? v : undefined);

/** Sign-in pages, outside the authenticated shell. */
export const accountsRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/auth/login",
    validateSearch: (s: Record<string, unknown>): { next?: string; error?: string } => ({
      next: str(s.next),
      error: str(s.error),
    }),
    beforeLoad: async ({ context }: Ctx) => {
      const bootstrap = await context.queryClient.fetchQuery(bootstrapQuery);
      if (bootstrap.needs_setup) {
        throw redirect({ to: "/setup" });
      }
    },
    component: LoginPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/auth/login/totp",
    validateSearch: (s: Record<string, unknown>): { next?: string; error?: string } => ({
      next: str(s.next),
      error: str(s.error),
    }),
    component: TotpPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/setup",
    beforeLoad: async ({ context }: Ctx) => {
      const bootstrap = await context.queryClient.fetchQuery(bootstrapQuery);
      if (bootstrap.needs_setup) {
        return;
      }
      const me = await context.queryClient.fetchQuery(meQuery);
      throw redirect(me ? { to: "/" } : { to: "/auth/login" });
    },
    component: SetupPage,
  }),
];

/** Pages for any signed-in user; registered under the authenticated shell. */
export const accountsAuthedRoutes = (parent: AnyRoute) => [
  createRoute({
    getParentRoute: () => parent,
    path: "/profile",
    // `?error=<code>` from the OIDC link/unlink browser routes.
    validateSearch: (s: Record<string, unknown>): { error?: string } => ({ error: str(s.error) }),
    component: ProfilePage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/users",
    beforeLoad: requireAuth("admin"),
    validateSearch: (s: Record<string, unknown>): { q?: string; role?: Role } => ({
      q: str(s.q),
      role: ROLES.find((r) => r === s.role),
    }),
    component: AdminUsersPage,
  }),
  createRoute({
    getParentRoute: () => parent,
    path: "/admin/api-keys",
    beforeLoad: requireAuth("admin"),
    component: AdminApiKeysPage,
  }),
];
