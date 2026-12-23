import { useMutation, useQueryClient } from "@tanstack/react-query";
import { meQuery, type User } from "../../app/auth";
import { type Prefs, savePrefs } from "./savePrefs";

/** Saves a preference for a Home card: applied at once, and undone when the server refuses it. */
export function usePreferenceSave() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (delta: Prefs) => savePrefs(queryClient, delta),
    onMutate: (delta) => {
      queryClient.setQueryData<User | null>(meQuery.queryKey, (user) =>
        user ? { ...user, preferences: { ...user.preferences, ...delta } } : user,
      );
    },
    onError: () => void queryClient.invalidateQueries({ queryKey: meQuery.queryKey }),
  });
}
