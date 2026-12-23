import { useMutation, useQueryClient } from "@tanstack/react-query";
import { meQuery, type User } from "../../app/auth";
import { type Prefs, savePrefs } from "./savePrefs";

/** Saves a preference for a Home card: applied at once, and undone when the server refuses it. */
export function usePreferenceSave() {
  const queryClient = useQueryClient();
  const apply = (delta: Prefs) =>
    queryClient.setQueryData<User | null>(meQuery.queryKey, (user) =>
      user ? { ...user, preferences: { ...user.preferences, ...delta } } : user,
    );
  return useMutation({
    mutationFn: (delta: Prefs) => savePrefs(queryClient, delta),
    onMutate: (delta) => {
      const before = queryClient.getQueryData<User | null>(meQuery.queryKey)?.preferences ?? {};
      apply(delta);
      return Object.fromEntries(Object.keys(delta).map((key) => [key, before[key]]));
    },
    onError: (_error, _delta, before) => {
      // Put back here too: the refetch may fail with whatever failed the save.
      apply(before ?? {});
      void queryClient.invalidateQueries({ queryKey: meQuery.queryKey });
    },
  });
}
