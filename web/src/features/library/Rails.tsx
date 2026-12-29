import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { useT } from "../../i18n";
import { HeroIcon } from "./HeroIcon";

/** `PosterCardComponents.rail_card_class/1`, fluid. */
export const RAIL_CARD_FLUID = "w-36 @4xl:w-40 @6xl:w-44 @[100rem]:w-52 @[130rem]:w-60";
/** `PosterCardComponents.backdrop_card_class/1`, fluid. */
export const BACKDROP_CARD_FLUID = "w-72 @4xl:w-80 @[100rem]:w-96 @[130rem]:w-[26rem]";

/** The rail's `p-3`, inside which its first card rests. */
const RAIL_GUTTER = 12;

/** Scrolls by as many whole cards as fit, so no card is skipped and none starts cut off. */
function turnPage(rail: HTMLElement, direction: "previous" | "next") {
  const box = rail.getBoundingClientRect();
  const start = box.left + RAIL_GUTTER;
  const end = box.right - RAIL_GUTTER;
  const cards = [...rail.children].map((card) => card.getBoundingClientRect());
  let target: DOMRect | undefined;
  if (direction === "next") {
    const ahead = cards.filter((card) => card.left > start + 1);
    target = ahead.find((card) => card.right > end + 1) ?? ahead.at(-1);
  } else {
    const behind = cards.filter((card) => card.left < start - 1);
    target = behind.find((card) => card.left >= start - (end - start) - 1) ?? behind.at(-1);
  }
  if (target) {
    rail.scrollBy({ left: target.left - start });
  } else {
    // Only the rest of a card wider than the rail is left.
    rail.scrollBy({ left: direction === "next" ? rail.scrollWidth : -rail.scrollWidth });
  }
}

/**
 * `PosterCardComponents.poster_rail/1`: the horizontal scroller every poster rail sits in. Instead
 * of Elixir's scrollbar it has an arrow on each side that has more cards; a touchscreen, which
 * swipes, shows neither.
 */
export function PosterRail({
  id,
  children,
  role,
  label,
  className = "",
}: {
  id: string;
  children: ReactNode;
  role?: string;
  label?: string;
  className?: string;
}) {
  const t = useT();
  const rail = useRef<HTMLDivElement>(null);
  const [more, setMore] = useState({ previous: false, next: false });
  const measure = useCallback(() => {
    const el = rail.current;
    if (!el) {
      return;
    }
    const previous = el.scrollLeft > 1;
    const next = el.scrollLeft + el.clientWidth < el.scrollWidth - 1;
    setMore((m) => (m.previous === previous && m.next === next ? m : { previous, next }));
  }, []);
  // After every render, because the cards may have changed.
  useEffect(measure);
  useEffect(() => {
    const observer = new ResizeObserver(measure);
    if (rail.current) {
      observer.observe(rail.current);
    }
    return () => observer.disconnect();
  }, [measure]);

  const arrow = (direction: "previous" | "next") =>
    // A `status` rail holds loading placeholders.
    more[direction] &&
    role !== "status" && (
      <button
        type="button"
        aria-controls={id}
        aria-label={direction === "previous" ? t("Previous") : t("Next")}
        className={`btn btn-circle absolute top-1/2 z-10 hidden -translate-y-1/2 border-0 bg-base-100/85 shadow-md hover:bg-base-100 [@media(hover:hover)]:inline-flex ${
          direction === "previous" ? "-left-2" : "-right-2"
        }`}
        onClick={() => rail.current && turnPage(rail.current, direction)}
      >
        <HeroIcon
          name={direction === "previous" ? "hero-chevron-left" : "hero-chevron-right"}
          className="h-5 w-5"
        />
      </button>
    );

  return (
    <div className="@container relative">
      {arrow("previous")}
      {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
      <div
        ref={rail}
        id={id}
        data-scroll-rail
        role={role}
        aria-label={label}
        className={`-mx-3 -mt-3 -mb-1 flex snap-x scroll-px-3 gap-3 overflow-x-auto p-3 [scrollbar-width:none] motion-safe:scroll-smooth [&::-webkit-scrollbar]:hidden ${className}`}
        onScroll={measure}
      >
        {children}
      </div>
      {arrow("next")}
    </div>
  );
}

/** The eight empty zones daisyUI's `hover-3d` reads the pointer from. */
export const Hover3dZones = () => (
  <>
    {Array.from({ length: 8 }, (_, i) => (
      // biome-ignore lint/suspicious/noArrayIndexKey: fixed, identical hover zones whose identity is their position
      <div key={i} />
    ))}
  </>
);

/** `CoreComponents.poster_figure/1`. */
export function PosterFigure({
  src,
  alt,
  loading = "lazy",
  className,
  overlay,
}: {
  src?: string | null;
  alt: string;
  loading?: "lazy" | "eager" | null;
  className?: string;
  overlay?: ReactNode;
}) {
  return (
    <div className="hover-3d grid w-full align-top">
      <figure
        className={["relative aspect-[2/3] overflow-hidden bg-base-300", className]
          .filter(Boolean)
          .join(" ")}
      >
        {src ? (
          <img
            src={src}
            alt={alt}
            loading={loading ?? undefined}
            className="h-full w-full object-cover"
          />
        ) : (
          <div className="flex h-full w-full items-center justify-center">
            <HeroIcon name="hero-film" className="h-16 w-16 text-base-content/20" />
          </div>
        )}
        {overlay}
      </figure>
      <Hover3dZones />
    </div>
  );
}

/** `PosterCardComponents.poster_card_body/1`. */
export function PosterCardBody({ title, meta }: { title: string; meta?: ReactNode }) {
  return (
    <div className="card-body p-3">
      <h3 className="line-clamp-2 min-h-[2lh] text-sm font-semibold" title={title}>
        {title}
      </h3>
      {meta && <div className="mt-auto flex flex-col gap-2">{meta}</div>}
    </div>
  );
}

/** `poster_card_rail_skeleton/1`: placeholder cards shaped like a rail card. */
export function PosterCardRailSkeleton({
  id,
  count = 10,
  variant = "poster",
}: {
  id: string;
  count?: number;
  variant?: "poster" | "backdrop";
}) {
  const t = useT();
  return (
    <PosterRail id={id} role="status" label={t("Loading titles")}>
      {Array.from({ length: count }, (_, i) => (
        <div
          // biome-ignore lint/suspicious/noArrayIndexKey: static skeleton cards with no identity beyond position
          key={i}
          data-skeleton-card
          className={`flex-shrink-0 ${variant === "backdrop" ? BACKDROP_CARD_FLUID : RAIL_CARD_FLUID}`}
        >
          <div className="card h-full bg-base-100 shadow-lg">
            <div
              className={`skeleton rounded-t-box rounded-b-none ${variant === "backdrop" ? "aspect-video" : "aspect-[2/3]"}`}
            />
            <div className="card-body p-3">
              <div className="skeleton h-4 w-full" />
              <div className="skeleton h-4 w-2/3" />
              <div className="mt-auto flex flex-col gap-4">
                <div className="skeleton h-4 w-10" />
                <div className="skeleton h-8 w-full" />
              </div>
            </div>
          </div>
        </div>
      ))}
    </PosterRail>
  );
}
