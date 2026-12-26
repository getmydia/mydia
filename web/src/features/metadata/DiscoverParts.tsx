import { Link } from "@tanstack/react-router";
import { type ReactNode, useEffect, useRef } from "react";
import type { components } from "../../api/schema";
import type { Role } from "../../app/auth";
import { backdropUrl, posterUrl, profileUrl } from "../../app/media";
import { useT } from "../../i18n";
import { HeroIcon } from "../collections/heroIcons";
import { PosterFigure } from "../collections/PosterFigure";
import { ShowStatusBadge } from "../library/PosterCard";
import { RAIL_CARD_FLUID } from "../library/Rails";
import { formatDate } from "../library/SeasonList";
import { SHOW_STATUS } from "../library/showStatus";
import { CastPerson } from "./CastPerson";
import type { PersonStub } from "./PersonModal";
import { TrailerPlayer } from "./TrailerPlayer";
import type { IgnoreControls } from "./titles";

export type Item = components["schemas"]["DiscoverItem"];
export type Person = components["schemas"]["PersonSearchResult"];
export type MediaMetadata = components["schemas"]["MediaMetadata"];

export const refOf = (item: Item) => `${item.provider}:${item.provider_id}`;
export const titleOf = (item: Item) =>
  item.title ?? item.name ?? item.original_title ?? item.original_name ?? "";

/**
 * The card/rail/modal action handlers (`DiscoverLive`'s `add_to_library`,
 * `open_add_config` and `request_media` events), threaded down to the cards.
 */
export type ItemActionsConfig = {
  role?: Role;
  isAdding: (item: Item) => boolean;
  isRequesting: (item: Item) => boolean;
  isRequested: (item: Item) => boolean;
  onAdd: (item: Item) => void;
  onAddConfig: (item: Item) => void;
  onRequest: (item: Item) => void;
};

/**
 * `trending_card_action/1`: a guest requests, an editor adds (with the
 * configure caret), an owned title links to its page, and a viewer who may do
 * neither gets no action. Ignored titles swap to Unignore.
 */
export function ItemActions({
  item,
  actions,
  ignored,
  onUnignore,
  unignoreId,
  className = "mt-2 w-full",
  large = false,
}: {
  item: Item;
  actions?: ItemActionsConfig;
  ignored: boolean;
  onUnignore?: () => void;
  unignoreId?: string;
  className?: string;
  /** Full-size buttons with the whole label, for the detail popup's header. */
  large?: boolean;
}) {
  const t = useT();
  const size = large ? "" : "btn-sm";
  if (ignored) {
    return (
      <button
        id={unignoreId}
        type="button"
        className={`btn ${size} ${className}`}
        onClick={onUnignore}
      >
        <HeroIcon name="eye" className="h-4 w-4" /> {t("Unignore")}
      </button>
    );
  }
  const owned = item.library_item_id;
  if (owned) {
    return (
      <Link
        to={item.media_type === "movie" ? "/movies/$id" : "/tv/$id"}
        params={{ id: owned }}
        className={`btn btn-ghost ${size} ${className}`}
      >
        <HeroIcon name="arrow-right" className="h-4 w-4" />
        {item.media_type === "movie" ? t("Go to Movie") : t("Go to Show")}
      </Link>
    );
  }
  if (!actions) {
    return null;
  }
  if (actions.role === "guest") {
    const requesting = actions.isRequesting(item);
    const requested = actions.isRequested(item);
    return (
      <button
        type="button"
        disabled={requested || requesting}
        className={`btn btn-primary ${size} ${className}`}
        onClick={() => actions.onRequest(item)}
      >
        {requesting ? (
          <>
            <span className="loading loading-spinner loading-xs" /> {t("Requesting...")}
          </>
        ) : requested ? (
          <>
            <HeroIcon name="check" className="h-4 w-4" /> {t("Requested")}
          </>
        ) : (
          <>
            <HeroIcon name="paper-airplane" className="h-4 w-4" />{" "}
            {t.pt("media request", "Request")}
          </>
        )}
      </button>
    );
  }
  if (actions.role !== "user" && actions.role !== "admin") {
    return null;
  }
  const adding = actions.isAdding(item);
  return (
    <div className={`join ${className}`}>
      <button
        type="button"
        disabled={adding}
        aria-label={t("Add to Library")}
        title={t("Add to Library")}
        className={`btn btn-primary ${size} join-item flex-1`}
        onClick={() => actions.onAdd(item)}
      >
        {adding ? (
          <>
            <span className="loading loading-spinner loading-xs" /> {t("Adding...")}
          </>
        ) : (
          <>
            <HeroIcon name="plus" className="h-4 w-4" />{" "}
            <span className={large ? "sm:hidden" : undefined}>{t.pt("add to library", "Add")}</span>
            {large && <span className="hidden sm:inline">{t("Add to Library")}</span>}
          </>
        )}
      </button>
      <button
        type="button"
        data-test="add-config-caret"
        aria-label={t("Configure before adding")}
        title={t("Configure before adding")}
        className={`btn btn-primary ${size} join-item px-2`}
        disabled={adding}
        onClick={() => actions.onAddConfig(item)}
      >
        <HeroIcon name="chevron-down" className="h-3 w-3" />
      </button>
    </div>
  );
}

/** `poster_card_grid_skeleton/1`: 20 placeholder cards shaped like a card with a body and an action. */
export function GridSkeleton({
  id,
  columns,
  count = 20,
}: {
  id?: string;
  columns: string;
  count?: number;
}) {
  const t = useT();
  return (
    <div
      id={id}
      className={`grid gap-4 md:gap-5 ${columns}`}
      role="status"
      aria-label={t("Loading titles")}
    >
      {Array.from({ length: count }, (_, i) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: identical placeholder skeletons; the position is their only identity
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
export function PosterRail({
  id,
  children,
  ...rest
}: { id: string; children: ReactNode } & Record<string, unknown>) {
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
        // biome-ignore lint/suspicious/noArrayIndexKey: identical placeholder skeletons; the position is their only identity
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
 * `trending_card/1`: a title with its rating, ignore control and its action
 * (Request for a guest, Add with the configure caret for an editor, Go to
 * Movie/Show when owned, Unignore while ignored).
 */
export function TitleCard({
  item,
  ignored = false,
  actions,
  onIgnore,
  onUnignore,
  onSelect,
  linkOwned = false,
  current = false,
  scope,
  posterSize = "w500",
  eager = false,
}: {
  item: Item;
  ignored?: boolean;
  actions?: ItemActionsConfig;
  /** Without one the card has no ignore button. */
  onIgnore?: () => void;
  onUnignore?: () => void;
  onSelect?: (item: Item) => void;
  /** The poster of an owned title links to its page. */
  linkOwned?: boolean;
  /** The title whose page this is: a ring, and nothing to click. */
  current?: boolean;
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
  const figure = (
    <PosterFigure
      src={item.poster_path ? posterUrl(item.poster_path, posterSize) : null}
      alt={title}
      loading={eager ? undefined : "lazy"}
      fallbackIcon={item.media_type === "movie" ? "film" : "tv"}
      className="rounded-t-box"
    />
  );
  return (
    <div
      className={`card group relative h-full bg-base-100 shadow-lg transition-shadow hover:shadow-xl ${current ? "ring-2 ring-primary" : ""} ${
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
      {!owned && !ignored && !current && onIgnore && (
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
            <span className="text-xs">{vote.toFixed(1)}</span>
          </div>
        </div>
      )}
      {owned && (
        <div className="absolute top-2 right-2 z-10">
          {item.library_monitored === false ? (
            <div
              role="img"
              aria-label={t("Unmonitored")}
              className="flex h-6 w-6 items-center justify-center rounded-full bg-base-300 shadow-md"
            >
              <HeroIcon name="minus-small" className="h-4 w-4 text-base-content/60" />
            </div>
          ) : (
            <div
              role="img"
              aria-label={t("In library")}
              className="flex h-6 w-6 items-center justify-center rounded-full bg-success shadow-md"
            >
              <HeroIcon name="check-mini" className="h-4 w-4 text-success-content" />
            </div>
          )}
        </div>
      )}
      <div>
        {current ? (
          figure
        ) : linkOwned && owned ? (
          <Link
            to={item.media_type === "movie" ? "/movies/$id" : "/tv/$id"}
            params={{ id: owned }}
            className="block"
            aria-label={title}
          >
            {figure}
          </Link>
        ) : onSelect ? (
          <button
            type="button"
            className="block w-full cursor-pointer text-left"
            aria-label={t("View details for %{title}", { title })}
            onClick={() => onSelect(item)}
          >
            {figure}
          </button>
        ) : (
          figure
        )}
      </div>
      <div className="card-body p-3">
        <h3 className="line-clamp-2 min-h-[2lh] text-sm font-semibold" title={title}>
          {title}
        </h3>
        <div className="mt-auto flex flex-col gap-2">
          {item.year && <p className="text-xs text-base-content/60">{item.year}</p>}
          {!current && (
            <ItemActions
              item={item}
              actions={actions}
              ignored={ignored}
              onUnignore={onUnignore}
              unignoreId={`discover-unignore-${domId}`}
            />
          )}
        </div>
      </div>
    </div>
  );
}

/** `media_rail/1`. */
export function MediaRail({
  id,
  items,
  header,
  open = true,
  actions,
  ignore,
  onSelect,
  linkOwned,
  isCurrent,
  fluid = false,
}: {
  id: string;
  items: Item[];
  /** The heading row. */
  header?: ReactNode;
  /** Whether the titles show, for a rail that can be folded. */
  open?: boolean;
  actions?: ItemActionsConfig;
  ignore?: IgnoreControls;
  onSelect?: (item: Item) => void;
  linkOwned?: boolean;
  isCurrent?: (item: Item) => boolean;
  /** Cards grow with the rail's width. */
  fluid?: boolean;
}) {
  if (items.length === 0) {
    return null;
  }
  return (
    <div id={id} className="mb-6 md:mb-8">
      {header}
      {open && (
        <PosterRail id={`${id}-items`}>
          {items.map((item) => (
            <div
              key={`${item.media_type}:${refOf(item)}`}
              id={`${id}-item-${item.provider_id}${item.media_type === "movie" ? "" : `-${item.media_type}`}`}
              className={`flex-shrink-0 snap-start ${fluid ? RAIL_CARD_FLUID : "w-36"}`}
            >
              <TitleCard
                item={item}
                actions={actions}
                scope={id}
                posterSize="w342"
                ignored={ignore?.isIgnored(item)}
                onIgnore={ignore && (() => ignore.onIgnore(item))}
                onUnignore={ignore && (() => ignore.onUnignore(item))}
                onSelect={onSelect}
                linkOwned={linkOwned}
                current={isCurrent?.(item)}
              />
            </div>
          ))}
        </PosterRail>
      )}
    </div>
  );
}

const RAIL_HEADING = "truncate text-lg font-semibold md:text-xl";

/** A rail's heading, with a badge beside it. */
export function RailHeading({ title, badge }: { title: string; badge?: ReactNode }) {
  return (
    <div className="mb-3 flex items-center justify-between gap-3">
      <h2 className={RAIL_HEADING}>{title}</h2>
      {badge && <div className="flex-shrink-0">{badge}</div>}
    </div>
  );
}

/** The heading of a rail that folds. */
export function FoldingRailHeading({
  id,
  title,
  count,
  open,
  onToggle,
}: {
  /** The rail's id. */
  id: string;
  title: string;
  count: number;
  open: boolean;
  onToggle: () => void;
}) {
  return (
    <div className="mb-3 flex items-center justify-between gap-3">
      <h2 className="min-w-0">
        <button
          type="button"
          id={`${id}-toggle`}
          className="flex w-full min-w-0 cursor-pointer items-center gap-2 text-left"
          aria-expanded={open}
          aria-controls={open ? `${id}-items` : undefined}
          onClick={onToggle}
        >
          <HeroIcon
            name={open ? "chevron-down" : "chevron-right"}
            className="h-4 w-4 shrink-0 text-base-content/40"
          />
          <span className={RAIL_HEADING}>{title}</span>
          <span className="badge badge-ghost badge-sm shrink-0">{count}</span>
        </button>
      </h2>
    </div>
  );
}

function formatRuntime(
  t: ReturnType<typeof useT>,
  minutes: number | null | undefined,
): string | null {
  if (!minutes || minutes <= 0) {
    return null;
  }
  const hours = Math.floor(minutes / 60);
  const mins = minutes % 60;
  if (hours > 0 && mins > 0) {
    return t.pt("runtime", "%{hours}h %{mins}m", { hours, mins });
  }
  if (hours > 0) {
    return t.pt("runtime", "%{hours}h", { hours });
  }
  return t.pt("runtime", "%{mins}m", { mins });
}

/**
 * `TrendingDetailModal`: the Discover detail popup with the item's metadata,
 * artwork, cast, trailer links and the same add/request actions as its card.
 */
export function DiscoverDetailModal({
  item,
  metadata,
  loading,
  error,
  actions,
  ignore,
  extraActions,
  replaceActions = false,
  recommendations,
  onSelect,
  onOpenPerson,
  onClose,
}: {
  item: Item;
  metadata?: MediaMetadata | undefined;
  loading: boolean;
  error: boolean;
  actions?: ItemActionsConfig;
  ignore?: IgnoreControls;
  /** Buttons after the add and ignore ones, for the list the title was opened from. */
  extraActions?: ReactNode;
  /** Whether `extraActions` stand in for the add and ignore buttons (`TrendingDetailModal`'s `:actions` slot). */
  replaceActions?: boolean;
  recommendations: Item[];
  /** Moves the dialog on to a recommended title. */
  onSelect: (item: Item) => void;
  onOpenPerson: (person: PersonStub) => void;
  onClose: () => void;
}) {
  const t = useT();
  const ignored = ignore?.isIgnored(item) ?? false;
  const title = metadata?.title ?? titleOf(item);
  const year = metadata?.year ?? item.year;
  const vote = metadata?.vote_average ?? item.vote_average;
  const backdrop = backdropUrl(metadata?.backdrop_path ?? item.backdrop_path);
  const poster = posterUrl(metadata?.poster_path ?? item.poster_path, "w185");
  const overview = metadata?.overview ?? item.overview;
  const genres = metadata?.genres ?? [];
  const runtime = formatRuntime(t, metadata?.runtime);
  const videos = (metadata?.videos ?? []).flatMap((v) =>
    v.key && (v.site == null || v.site.toLowerCase() === "youtube")
      ? [{ key: v.key, name: v.name }]
      : [],
  );
  const show = metadata?.media_type === "tv_show";
  const release = show ? metadata?.first_air_date : metadata?.release_date;
  const status = show && metadata?.status ? SHOW_STATUS[metadata.status] : undefined;
  const seasons = metadata?.number_of_seasons ?? 0;
  return (
    <div
      id="trending-detail-modal"
      className="modal modal-open z-[900]"
      role="dialog"
      aria-modal="true"
      aria-labelledby="trending-detail-title"
    >
      <div className="modal-box flex max-h-[90vh] w-11/12 max-w-5xl flex-col overflow-hidden p-0">
        <div
          id="trending-detail-modal-header"
          className="relative min-h-48 shrink-0 bg-base-300 md:min-h-64"
        >
          {backdrop ? (
            <div className="absolute inset-0">
              <img src={backdrop} alt="" className="h-full w-full object-cover" />
              <div className="absolute inset-0 bg-gradient-to-t from-base-100 via-base-100/50 to-transparent" />
            </div>
          ) : (
            <div className="absolute inset-0 bg-gradient-to-br from-primary/20 to-secondary/20" />
          )}
          <button
            type="button"
            aria-label={t("Close")}
            className="btn btn-circle btn-ghost btn-sm absolute top-4 right-4 z-10 bg-base-100/50 hover:bg-base-100"
            onClick={onClose}
          >
            <HeroIcon name="x-mark" className="h-5 w-5" />
          </button>
          <div className="relative flex min-h-48 flex-col justify-end p-4 pt-14 md:min-h-64 md:p-6">
            <div className="flex flex-wrap items-end gap-4">
              <img
                src={poster}
                alt={title}
                className="hidden w-20 rounded-lg shadow-xl sm:block md:w-28"
              />
              <div className="min-w-0 flex-1">
                <h2
                  id="trending-detail-title"
                  className="pr-10 text-2xl font-bold text-white drop-shadow-lg md:text-3xl"
                >
                  {title}
                </h2>
                <div className="mt-1 flex flex-wrap items-center gap-2">
                  {year != null && <span className="badge badge-ghost">{year}</span>}
                  {metadata?.content_rating && (
                    <span
                      id="trending-detail-content-rating"
                      className="badge badge-outline badge-sm"
                    >
                      {metadata.content_rating}
                    </span>
                  )}
                  {release && (
                    <span id="trending-detail-release-date" className="badge badge-ghost">
                      {formatDate(release, t)}
                    </span>
                  )}
                  {status && <ShowStatusBadge status={status} />}
                  {typeof vote === "number" && vote > 0 && (
                    <span className="badge badge-warning gap-1">
                      <HeroIcon name="star-solid" className="h-3 w-3" />
                      {vote.toFixed(1)}
                    </span>
                  )}
                  {runtime && <span className="badge badge-ghost">{runtime}</span>}
                  {seasons > 0 && (
                    <span className="badge badge-ghost">
                      {t.nt("%{count} season", "%{count} seasons", seasons)}
                    </span>
                  )}
                </div>
                {genres.length > 0 && (
                  <div
                    id="trending-detail-genres"
                    className="mt-2 flex flex-wrap items-center gap-2"
                  >
                    {genres.map((genre) => (
                      <span key={genre} className="badge badge-outline">
                        {genre}
                      </span>
                    ))}
                  </div>
                )}
              </div>
              <div
                id="trending-detail-modal-actions"
                className="flex w-full shrink-0 flex-wrap items-center gap-2 sm:w-auto"
              >
                {!replaceActions && (
                  <ItemActions
                    item={item}
                    actions={actions}
                    ignored={ignored}
                    onUnignore={() => ignore?.onUnignore(item)}
                    unignoreId="detail-unignore"
                    className=""
                    large
                  />
                )}
                {!replaceActions && ignore && !item.library_item_id && !ignored && (
                  <button
                    id="detail-ignore"
                    type="button"
                    className="btn btn-outline"
                    onClick={() => ignore.onIgnore(item)}
                  >
                    <HeroIcon name="eye-slash" className="h-4 w-4" /> {t("Ignore")}
                  </button>
                )}
                {extraActions}
              </div>
            </div>
          </div>
        </div>
        <div id="trending-detail-modal-body" className="flex-1 overflow-y-auto">
          <div className="p-4 md:p-6">
            {loading ? (
              <div className="flex items-center justify-center py-12">
                <span className="loading loading-spinner loading-lg" />
                <span className="ml-3 text-base-content/70">{t("Loading details...")}</span>
              </div>
            ) : error ? (
              <div role="alert" className="alert alert-error">
                <span>{t("Couldn't load details.")}</span>
              </div>
            ) : (
              <div className="space-y-6">
                {videos.length > 0 && (
                  <div>
                    <h3 className="mb-3 text-lg font-semibold">{t("Trailer")}</h3>
                    <TrailerPlayer videos={videos} />
                  </div>
                )}
                {overview && (
                  <div>
                    <h3 className="mb-2 text-lg font-semibold">{t("Synopsis")}</h3>
                    <p className="leading-relaxed text-base-content/80">{overview}</p>
                  </div>
                )}
                {(metadata?.cast ?? []).length > 0 && (
                  <div>
                    <h3 className="mb-3 text-lg font-semibold">{t("Cast")}</h3>
                    <div className="grid grid-cols-3 gap-3 sm:grid-cols-4 md:grid-cols-6">
                      {(metadata?.cast ?? []).slice(0, 6).map((member, index) => (
                        <CastPerson
                          // biome-ignore lint/suspicious/noArrayIndexKey: an actor credited twice is listed twice
                          key={`${member.name ?? ""}|${member.character ?? ""}|${index}`}
                          member={member}
                          index={index}
                          onOpen={onOpenPerson}
                        />
                      ))}
                    </div>
                  </div>
                )}
              </div>
            )}
          </div>
          <div className="px-4 pb-4 md:px-6">
            <MediaRail
              id="detail-recommendations"
              header={<RailHeading title={t("More like this")} />}
              items={recommendations}
              actions={actions}
              onSelect={onSelect}
            />
          </div>
        </div>
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop bg-black/70" onClick={onClose} />
    </div>
  );
}

/**
 * `load_more_sentinel/1`: asks for the next page about a screen and a
 * half before the end. A failed page keeps it quiet until Retry.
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
    if (!el || !armed || typeof IntersectionObserver === "undefined") {
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          more.current();
        }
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
          <button
            id={`${id}-retry`}
            type="button"
            className="btn btn-ghost btn-sm"
            onClick={onMore}
          >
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
  onOpen,
}: {
  people: Person[];
  loading: boolean;
  error: boolean;
  onRetry: () => void;
  onOpen: (person: PersonStub) => void;
}) {
  const t = useT();
  if (loading) {
    return (
      <div id="discover-people-loading" className="flex justify-center py-16">
        <span className="loading loading-spinner loading-lg text-primary" />
      </div>
    );
  }
  if (error) {
    return (
      <div
        id="discover-people-error"
        role="alert"
        className="alert alert-error alert-soft mx-auto max-w-xl"
      >
        <HeroIcon name="exclamation-triangle" className="h-5 w-5" />
        <span>{t("Could not load people. The metadata service may be unavailable.")}</span>
        <button id="discover-people-retry" type="button" className="btn btn-sm" onClick={onRetry}>
          {t("Try again")}
        </button>
      </div>
    );
  }
  if (people.length === 0) {
    return (
      <div
        id="discover-people-empty"
        className="flex flex-col items-center justify-center gap-4 py-16"
      >
        <div className="rounded-full bg-base-200 p-6">
          <HeroIcon name="user" className="h-10 w-10 text-base-content/40" />
        </div>
        <p className="text-lg font-medium text-base-content/80">{t("No people found")}</p>
      </div>
    );
  }
  return (
    <div
      id="discover-people-results"
      className="grid grid-cols-3 gap-x-4 gap-y-6 sm:grid-cols-4 md:grid-cols-6 lg:grid-cols-8"
    >
      {people.map((person) => {
        const knownFor =
          person.known_for.length > 0 ? person.known_for.join(", ") : person.known_for_department;
        return (
          <button
            key={person.tmdb_id}
            id={`discover-person-${person.tmdb_id}`}
            type="button"
            className="group min-w-0 cursor-pointer self-start text-center"
            onClick={() =>
              onOpen({
                id: person.tmdb_id,
                name: person.name,
                profilePath: person.profile_path ?? null,
              })
            }
          >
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
          </button>
        );
      })}
    </div>
  );
}
