import type { QueryClient } from "@tanstack/react-query";
import { api } from "../../api/client";
import { meQuery, type User } from "../../app/auth";

export type Prefs = Record<string, unknown>;

/** Merges `delta` into the signed-in user's preferences and caches the result, which applies it. */
export async function savePrefs(queryClient: QueryClient, delta: Prefs): Promise<void> {
  const { data, error } = await api.PATCH("/api/v1/accounts/me/preferences", { body: delta });
  if (error || !data) {
    throw new Error("could not save preferences", { cause: error });
  }
  // A read already on its way would put the old preferences back.
  await queryClient.cancelQueries({ queryKey: meQuery.queryKey });
  // Only what this call saved: its reply can arrive after a newer save's.
  const saved = Object.fromEntries(
    Object.keys(delta).map((key) => [key, (data as Prefs)[key] ?? delta[key]]),
  );
  queryClient.setQueryData<User | null>(meQuery.queryKey, (user) =>
    user ? { ...user, preferences: { ...user.preferences, ...saved } } : user,
  );
}
