import type { QueryClient } from "@tanstack/react-query";
import { redirect } from "@tanstack/react-router";
import { flash } from "../components/Flash";
import { t } from "../i18n";
import { type AdminHub, type AdminPageKey, adminPage, pageVisible } from "./adminNav";
import { type Role, requireAuth } from "./auth";
import { shellFlagsQuery, useShellFlags } from "./navData";

/**
 * `requireAuth()` for a page that only serves the player (`MydiaWeb.PlayerHooks`):
 * with `ENABLE_PLAYER=false` it goes home with a message.
 */
export function requirePlayer(minRole?: Role) {
  const auth = requireAuth(minRole);
  return async (args: Parameters<typeof auth>[0]) => {
    const session = await auth(args);
    if (!(await playerOn(args.context.queryClient))) {
      flash("error", t("The player is disabled on this server."));
      throw redirect({ to: "/" });
    }
    return session;
  };
}

/** On when the flags cannot be read, as in `useShellFlags()`: the server refuses by itself. */
async function playerOn(queryClient: QueryClient): Promise<boolean> {
  try {
    return (await queryClient.fetchQuery(shellFlagsQuery)).player_enabled;
  } catch {
    return true;
  }
}

/** The pages of `hub` in `pages` whose feature gate is on (`AdminNav.visible_pages/1`). */
export function useHubPages<P extends { key: AdminPageKey; hub: AdminHub }>(
  pages: readonly P[],
  hub: AdminHub,
): P[] {
  const gates = { playerEnabled: useShellFlags().player_enabled };
  return pages.filter((p) => p.hub === hub && pageVisible(adminPage(p.key), gates));
}
