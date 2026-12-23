import { useRouter } from "@tanstack/react-router";
import type { AnchorHTMLAttributes, MouseEvent } from "react";

/**
 * Elixir's `<.link navigate={path}>`: a plain anchor that navigates client
 * side, to any path whether or not a route is registered for it yet.
 * Modified clicks (new tab, download) keep the browser's behaviour.
 */
export function AppLink({
  to,
  onClick,
  ...rest
}: AnchorHTMLAttributes<HTMLAnchorElement> & { to: string }) {
  const router = useRouter();
  const click = (e: MouseEvent<HTMLAnchorElement>) => {
    onClick?.(e);
    if (e.defaultPrevented || e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) {
      return;
    }
    e.preventDefault();
    void router.navigate({ href: to });
  };
  return <a {...rest} href={to} onClick={click} />;
}

/**
 * `SidebarComponents.nav_active?/3`: with `exact` only the path itself
 * counts; otherwise any sub-path does too, so `/movies/42` highlights Movies.
 */
export function navActive(
  current: string | null | undefined,
  path: string,
  exact = false,
): boolean {
  if (!current) {
    return false;
  }
  return exact ? current === path : current === path || current.startsWith(`${path}/`);
}

/** Joins class names, dropping falsy ones (HEEx's class lists). */
export function cx(...names: (string | false | null | undefined)[]): string | undefined {
  const joined = names.filter(Boolean).join(" ");
  return joined || undefined;
}
