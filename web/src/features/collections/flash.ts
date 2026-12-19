import { useEffect, useState } from "react";
import type { Flash } from "../accounts/adminUi";

/**
 * A flash that survives one navigation, like Phoenix's `put_flash` before
 * `push_navigate`: the next page to mount that uses `useFlash` shows it.
 */
let pending: Flash | null = null;

export function flashNext(flash: Flash) {
  pending = flash;
}

/**
 * The page's flash state, starting with the one carried over, if any
 * (unless `carry` is false: a page nested in another that shows it).
 */
export function useFlash(carry = true) {
  // Read without clearing (StrictMode runs initializers twice); the
  // mount effect consumes it.
  const state = useState<Flash | null>(() => (carry ? pending : null));
  const carried = state[0];
  // biome-ignore lint/correctness/useExhaustiveDependencies: only the first render's value is the carried-over flash
  useEffect(() => {
    if (carried && pending === carried) {
      pending = null;
    }
    // Only the first render's value is the carried-over one.
  }, []);
  return state;
}
