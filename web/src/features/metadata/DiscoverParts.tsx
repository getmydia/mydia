import { Link } from "@tanstack/react-router";
import { type ReactNode, useEffect, useRef } from "react";
import type { components } from "../../api/schema";
import { posterUrl, profileUrl } from "../../app/media";
import { useT } from "../../i18n";
import { HeroIcon } from "../collections/heroIcons";
import { PosterFigure } from "../collections/PosterFigure";

export type Item = components["schemas"]["DiscoverItem"];
export type Person = components["schemas"]["PersonSearchResult"];

export const refOf = (item: Item) => `${item.provider}:${item.provider_id}`;
export const titleOf = (item: Item) => item.title ?? item.name ?? item.original_title ?? item.original_name ?? "";

/** `poster_card_grid_skeleton/1`: 20 placeholder cards shaped like a card with a body and an action. */
export function GridSkeleton({ id, columns, count = 20 }: { id?: string; columns: string; count?: number }) {
  const t = useT();
  return (
    <div id={id} className={`grid gap-4 md:gap-5 ${columns}`} role="status" aria-label={t("Loading titles")}>
      {Array.from({ length: count }, (_, i) => (
        <div key={i} className="card h-full bg-base-100 shadow-lg">
          <div className="skeleton aspect-[2/3] rounded-t-box rounded-b-none" />
          <div className="card-body p-3">
            <div className="skeleton h-4 w-full" />
            <div className="skeleton h-4 w-2/3" />
            <div className="mt-auto flex flex-col gap-4">
              <div className="skeleton h-4 w-10" />
              <div className="skeleton h-8 w-full" />
            </div>
          </div>
        </div>
      ))}
    </div>
  );
}

/** `poster_rail/1`: the horizontal scroller every poster rail sits in. */
export function PosterRail({ id, children, ...rest }: { id: string; children: ReactNode } & Record<string, unknown>) {
  return (
    <div className="@container">
      <div
        id={id}
        data-scroll-rail
        className="-mx-3 -mt-3 -mb-1 flex snap-x scroll-px-3 gap-3 overflow-x-auto scroll-smooth p-3"
        {...rest}
      >
        {children}
      </div>
    </div>
  );
}

/** `poster_card_rail_skeleton/1`. */
export function RailSkeleton({ id, count = 10 }: { id: string; count?: number }) {
  const t = useT();
  return (
    <PosterRail id={id} role="status" aria-label={t("Loading titles")}>
      {Array.from({ length: count }, (_, i) => (
        <div key={i} data-skeleton-card className="w-36 flex-shrink-0">
          <div className="card h-full bg-base-100 shadow-lg">
            <div className="skeleton aspect-[2/3] rounded-t-box rounded-b-none" />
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

/**
 * `trending_card/1`: a title with its rating, ignore control and either
 * "Go to Movie/Show" (owned) or Unignore. Adding or requesting a title is not
 * ported yet, so an unowned card has no action.
 */
export function TitleCard({
  item,
  ignored,
  onIgnore,
  onUnignore,
  scope,
  posterSize = "w500",
  eager = false,
}: {
  item: Item;
  ignored: boolean;
  onIgnore: () => void;
  onUnignore: () => void;
  /** The rail's id, so a title in two rails still has unique ids. */
  scope?: string;
  posterSize?: string;
  eager?: boolean;
}) {
  const t = useT();
  const title = titleOf(item);
  const vote = item.vote_average ?? 0;
  const owned = item.library_item_id;
  const ref = refOf(item).replace(":", "-");
  const domId = scope ? `${scope}-${item.media_type}-${ref}` : ref;
  return (
    <div
      className={`card group relative h-full bg-base-100 shadow-lg transition-shadow hover:shadow-xl ${
        ignored ? "[&_figure]:opacity-50 [&_figure]:grayscale" : ""
      }`}
    >
      {ignored && (
        <div className="absolute top-2 left-2 z-10">
          <span className="badge badge-neutral badge-sm gap-1 shadow-md">
            <HeroIcon name="eye-slash-mini" className="h-3 w-3" />
            {t.pt("discover title state", "Ignored")}
          </span>
        </div>
      )}
      {!owned && !ignored && (
        <button
          id={`discover-ignore-${domId}`}
          type="button"
          aria-label={t("Ignore")}
          title={t("Ignore")}
          className="btn btn-circle btn-sm absolute top-2 right-2 z-10 border-0 bg-base-100/85 shadow-md transition-opacity group-hover:opacity-100 focus-visible:opacity-100 [@media(hover:hover)]:opacity-0"
          onClick={onIgnore}
        >
          <HeroIcon name="eye-slash" className="h-4 w-4" />
        </button>
      )}
      {vote > 0 && !ignored && (
        <div className="absolute top-2 left-2 z-10">
          <div className="badge badge-warning gap-1 shadow-md">
            <HeroIcon name="star-solid" className="h-3 w-3" />
            <span className="text-xs">{Math.round(vote * 10) / 10}</span>
          </div>
        </div>
      )}
      <div>
        <PosterFigure
          src={item.poster_path ? posterUrl(item.poster_path, posterSize) : null}
          alt={title}
          loading={eager ? undefined : "lazy"}
          fallbackIcon={item.media_type === "movie" ? "film" : "tv"}
          className="rounded-t-box"
        />
      </div>
      <div className="card-body p-3">
        <h3 className="line-clamp-2 min-h-[2lh] text-sm font-semibold" title={title}>
          {title}
        </h3>
        <div className="mt-auto flex flex-col gap-2">
          {item.year && <p className="text-xs text-base-content/60">{item.year}</p>}
          {ignored ? (
            <button id={`discover-unignore-${domId}`} type="button" className="btn btn-sm mt-2 w-full" onClick={onUnignore}>
              <HeroIcon name="eye" className="h-4 w-4" /> {t("Unignore")}
            </button>
          ) : (
            owned && (
              <Link
                to={item.media_type === "movie" ? "/movies/$id" : "/tv/$id"}
                params={{ id: owned }}
                className="btn btn-ghost btn-sm mt-2 w-full"
              >
                <HeroIcon name="arrow-right" className="h-4 w-4" />
                {item.media_type === "movie" ? t("Go to Movie") : t("Go to Show")}
              </Link>
            )
          )}
        </div>
      </div>
    </div>
  );
}

/** `media_rail/1` without its header (the rows draw their own). */
export function MediaRail({
  id,
  items,
  isIgnored,
  onIgnore,
  onUnignore,
}: {
  id: string;
  items: Item[];
  isIgnored: (item: Item) => boolean;
  onIgnore: (item: Item) => void;
  onUnignore: (item: Item) => void;
}) {
  if (items.length === 0) return null;
  return (
    <div id={id} className="mb-6 md:mb-8">
      <PosterRail id={`${id}-items`}>
        {items.map((item) => (
          <div
            key={`${item.media_type}:${refOf(item)}`}
            id={`${id}-item-${item.provider_id}${item.media_type === "movie" ? "" : `-${item.media_type}`}`}
            className="w-36 flex-shrink-0 snap-start"
          >
            <TitleCard
              item={item}
              scope={id}
              posterSize="w342"
              ignored={isIgnored(item)}
              onIgnore={() => onIgnore(item)}
              onUnignore={() => onUnignore(item)}
            />
          </div>
        ))}
      </PosterRail>
    </div>
  );
}

/**
 * `load_more_sentinel/1`: asks for the next page about a screen and a half
 * before the end. A failed page keeps it quiet until Retry.
 */
export function LoadMoreSentinel({
  id,
  hasMore,
  loadingMore,
  error,
  onMore,
}: {
  id: string;
  hasMore: boolean;
  loadingMore: boolean;
  error: boolean;
  onMore: () => void;
}) {
  const t = useT();
  const ref = useRef<HTMLDivElement>(null);
  const armed = hasMore && !loadingMore && !error;
  const more = useRef(onMore);
  more.current = onMore;
  useEffect(() => {
    const el = ref.current;
    if (!el || !armed || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) more.current();
      },
      { rootMargin: "150% 0px" },
    );
    observer.observe(el);
    return () => observer.disconnect();
  }, [armed]);
  return (
    <div id={id} ref={ref} data-has-more={String(armed)} className="flex justify-center py-8">
      {error ? (
        <div id={`${id}-error`} className="flex items-center gap-3 text-sm text-base-content/60">
          {t("Couldn't load more results.")}
          <button id={`${id}-retry`} type="button" className="btn btn-ghost btn-sm" onClick={onMore}>
            <HeroIcon name="arrow-path" className="h-4 w-4" /> {t("Retry")}
          </button>
        </div>
      ) : (
        hasMore && <span className="loading loading-spinner loading-md text-primary" />
      )}
    </div>
  );
}

/** `people_results/1`: round headshots with the name and a known-for line. */
export function PeopleResults({
  people,
  loading,
  error,
  onRetry,
}: {
  people: Person[];
  loading: boolean;
  error: boolean;
  onRetry: () => void;
}) {
  const t = useT();
  if (loading)
    return (
      <div id="discover-people-loading" className="flex justify-center py-16">
        <span className="loading loading-spinner loading-lg text-primary" />
      </div>
    );
  if (error)
    return (
      <div id="discover-people-error" role="alert" className="alert alert-error alert-soft mx-auto max-w-xl">
        <HeroIcon name="exclamation-triangle" className="h-5 w-5" />
        <span>{t("Could not load people. The metadata service may be unavailable.")}</span>
        <button id="discover-people-retry" type="button" className="btn btn-sm" onClick={onRetry}>
          {t("Try again")}
        </button>
      </div>
    );
  if (people.length === 0)
    return (
      <div id="discover-people-empty" className="flex flex-col items-center justify-center gap-4 py-16">
        <div className="rounded-full bg-base-200 p-6">
          <HeroIcon name="user" className="h-10 w-10 text-base-content/40" />
        </div>
        <p className="text-lg font-medium text-base-content/80">{t("No people found")}</p>
      </div>
    );
  return (
    <div id="discover-people-results" className="grid grid-cols-3 gap-x-4 gap-y-6 sm:grid-cols-4 md:grid-cols-6 lg:grid-cols-8">
      {people.map((person) => {
        const knownFor = person.known_for.length > 0 ? person.known_for.join(", ") : person.known_for_department;
        return (
          <div key={person.tmdb_id} id={`discover-person-${person.tmdb_id}`} className="group min-w-0 self-start text-center">
            {person.profile_path ? (
              <img
                src={profileUrl(person.profile_path) ?? undefined}
                alt={person.name}
                loading="lazy"
                className="mx-auto mb-2 h-20 w-20 rounded-full object-cover transition group-hover:ring-2 group-hover:ring-primary md:h-24 md:w-24"
              />
            ) : (
              <div className="mx-auto mb-2 flex h-20 w-20 items-center justify-center rounded-full bg-base-300 transition group-hover:ring-2 group-hover:ring-primary md:h-24 md:w-24">
                <HeroIcon name="user" className="h-10 w-10 text-base-content/30" />
              </div>
            )}
            <p className="line-clamp-1 text-sm font-medium">{person.name}</p>
            {knownFor && <p className="line-clamp-2 text-xs text-base-content/60">{knownFor}</p>}
          </div>
        );
      })}
    </div>
  );
}
