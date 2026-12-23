import type { QueryClient } from "@tanstack/react-query";
import type { User } from "../../app/auth";

/** Who left the flow in this page load, so a failed save of `done` does not send them back. */
const left = new WeakMap<QueryClient, string>();

export function leaveForSession(queryClient: QueryClient, userId: string) {
  left.set(queryClient, userId);
}

/** Whether opening Home should start the flow: a new account that has not finished or left it. */
export function needsWelcome(queryClient: QueryClient, user: User): boolean {
  return user.preferences.onboarding === "pending" && left.get(queryClient) !== user.id;
}
