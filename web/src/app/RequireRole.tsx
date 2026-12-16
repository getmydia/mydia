import type { ReactNode } from "react";
import { type Role, atLeast, useMe } from "./auth";

/** Renders `children` only for a signed-in user at `min` or above. */
export function RequireRole({ min, children }: { min: Role; children: ReactNode }) {
  const me = useMe();
  return atLeast(me.data?.role, min) ? <>{children}</> : null;
}
