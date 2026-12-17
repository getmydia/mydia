import type { ReactNode } from "react";
import { HeroIcon } from "./heroIcons";

/**
 * `CoreComponents.poster_figure/1`: the poster inside the `hover-3d` wrapper
 * (the eight empty cells are the hover tilt's hit areas), with a fallback icon
 * when there is no poster.
 */
export function PosterFigure({
  src,
  alt,
  loading = "lazy",
  fallbackIcon = "film",
  className = "",
  children,
}: {
  src: string | null | undefined;
  alt: string;
  loading?: "lazy" | "eager";
  fallbackIcon?: string;
  className?: string;
  children?: ReactNode;
}) {
  return (
    <div className="hover-3d grid w-full align-top">
      <figure className={`relative aspect-[2/3] overflow-hidden bg-base-300 ${className}`}>
        {src ? (
          <img src={src} alt={alt} loading={loading} className="h-full w-full object-cover" />
        ) : (
          <div className="flex h-full w-full items-center justify-center">
            <HeroIcon name={fallbackIcon} className="h-16 w-16 text-base-content/20" />
          </div>
        )}
        {children}
      </figure>
      <div />
      <div />
      <div />
      <div />
      <div />
      <div />
      <div />
      <div />
    </div>
  );
}
