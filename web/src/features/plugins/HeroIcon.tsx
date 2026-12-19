import type { CSSProperties } from "react";
import { HEROICONS } from "./heroicons.generated";

// The heroicons Tailwind plugin emits each `hero-*` class as a component rule
// (display, size, mask fill), so a utility such as `inline` or `w-3` on the same
// element wins. Inline styles would beat those utilities (Elixir's `inline` on
// a 12px icon collapses it to nothing), so the fill lives in the components layer.
const STYLE_ID = "plugins-hero-mask-style";
const MASK_CSS =
  "@layer theme, base, components, utilities;" +
  "@layer components{.hero-mask{-webkit-mask-repeat:no-repeat;mask-repeat:no-repeat;background-color:currentColor;" +
  "vertical-align:middle;display:inline-block;width:1.5rem;height:1.5rem}}";

function ensureMaskStyle() {
  if (typeof document === "undefined" || document.getElementById(STYLE_ID)) {
    return;
  }
  const el = document.createElement("style");
  el.id = STYLE_ID;
  el.textContent = MASK_CSS;
  document.head.append(el);
}

/**
 * Elixir's `<.icon name="hero-..." class="...">`: a `<span>` masked by the
 * Heroicon SVG and filled with `currentColor`. An unknown name renders nothing.
 */
export function HeroIcon({ name, className }: { name: string; className?: string }) {
  const key = name.startsWith("hero-") ? name.slice(5) : name;
  const svg = HEROICONS[key];
  if (!svg) {
    return null;
  }
  ensureMaskStyle();
  const mask = `url("data:image/svg+xml;utf8,${encodeURIComponent(svg)}")`;
  // Longhands only: the `mask` shorthand would reset the layered `mask-repeat`.
  const style: CSSProperties = { WebkitMaskImage: mask, maskImage: mask };
  return (
    <span
      className={[`hero-${key}`, "hero-mask", className].filter(Boolean).join(" ")}
      style={style}
    />
  );
}
