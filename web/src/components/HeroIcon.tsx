import type { CSSProperties } from "react";
import { HEROICONS } from "./heroicons.generated";

const SIZING = /(^|\s)(max-)?[a-z0-9]*:?(w|h|size)-/;

/**
 * Elixir's `<.icon name="hero-..." class="...">`: a `<span>` masked by the
 * Heroicon SVG and filled with `currentColor`, exactly as the heroicons
 * Tailwind plugin (`assets/vendor/heroicons.js`) draws it, so the two UIs
 * render the same pixels. `name` takes the `hero-` prefix or not. The plugin's
 * default size (24px, 20px for `-mini`, 16px for `-micro`) applies only when
 * `className` sets no width, height or size. An unknown name renders nothing.
 */
export function HeroIcon({
  name,
  className,
  id,
}: {
  name: string;
  className?: string;
  id?: string;
}) {
  const key = name.startsWith("hero-") ? name.slice(5) : name;
  const icon = HEROICONS[key];
  if (!icon) {
    return null;
  }
  const [size, svg] = icon;
  const mask = `url("data:image/svg+xml;utf8,${encodeURIComponent(svg)}")`;
  const style: CSSProperties = {
    WebkitMask: mask,
    mask,
    maskRepeat: "no-repeat",
    WebkitMaskRepeat: "no-repeat",
    backgroundColor: "currentColor",
    verticalAlign: "middle",
  };
  // An inline display would beat a responsive class such as `hidden 2xl:inline-block`.
  if (!/\bhidden\b/.test(className ?? "")) {
    style.display = "inline-block";
  }
  if (!className || !SIZING.test(className)) {
    style.width = `${size * 0.25}rem`;
    style.height = `${size * 0.25}rem`;
  }
  return (
    <span id={id} className={[`hero-${key}`, className].filter(Boolean).join(" ")} style={style} />
  );
}

/** Whether a Heroicon is bundled under `name` (with or without `hero-`). */
export function hasHeroIcon(name: string): boolean {
  return Object.hasOwn(HEROICONS, name.startsWith("hero-") ? name.slice(5) : name);
}
