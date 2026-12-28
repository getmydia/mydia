import { useQuery } from "@tanstack/react-query";
import { backdropUrl, posterUrl } from "../../../app/media";
import { useT } from "../../../i18n";
import { type Item, ItemActions, titleOf } from "../../metadata/DiscoverParts";
import type { DiscoverMediaType } from "../../metadata/libraryApi";
import type { Titles } from "../../metadata/titles";
import { HeroIcon } from "../HeroIcon";
import { DetailLink } from "../PosterCard";
import { BACKDROP_CARD_FLUID, Hover3dZones, PosterCardRailSkeleton, PosterRail } from "../Rails";
import { trendingQuery } from "./trending";

/** How many titles a trending rail takes, and its skeleton draws. */
export const RAIL_LIMIT = 20;

/** `BackdropCardComponents.backdrop_card/1`: a landscape card with the poster card's actions. */
function BackdropCard({ item, titles }: { item: Item; titles: Titles }) {
  const t = useT();
  const title = titleOf(item);
  const vote = item.vote_average ?? 0;
  const monitored = item.library_monitored !== false;
  const poster = posterUrl(item.poster_path, "w342");
  return (
    <div
      data-backdrop-card
      className="card relative h-full bg-base-100 shadow-lg transition-shadow hover:shadow-xl"
    >
      {vote > 0 && (
        <span
          data-role="backdrop-rating"
          className="badge badge-warning badge-sm pointer-events-none absolute top-2 left-2 z-10 gap-1 shadow-md"
        >
          <HeroIcon name="hero-star-solid" className="h-3 w-3" />
          {vote.toFixed(1)}
        </span>
      )}
      {item.library_item_id && (
        <div
          role="img"
          aria-label={monitored ? t("In library") : t("Unmonitored")}
          className={`pointer-events-none absolute top-2 right-2 z-10 flex h-6 w-6 items-center justify-center rounded-full shadow-md ${monitored ? "bg-success" : "bg-base-300"}`}
        >
          <HeroIcon
            name={monitored ? "hero-check-mini" : "hero-minus-small"}
            className={`h-4 w-4 ${monitored ? "text-success-content" : "text-base-content/60"}`}
          />
        </div>
      )}
      <button
        type="button"
        className="hover-3d grid w-full cursor-pointer text-left"
        aria-label={t("View details for %{title}", { title })}
        onClick={() => titles.openTitle(item)}
      >
        <figure className="relative aspect-video overflow-hidden rounded-t-box bg-base-300">
          {item.backdrop_path ? (
            <img
              src={backdropUrl(item.backdrop_path, "w780") ?? ""}
              alt={title}
              loading="lazy"
              className="h-full w-full object-cover"
            />
          ) : poster ? (
            <>
              <img
                src={poster}
                alt=""
                aria-hidden="true"
                loading="lazy"
                className="absolute inset-0 h-full w-full scale-110 object-cover opacity-60 blur-xl"
              />
              <img
                src={poster}
                alt={title}
                loading="lazy"
                className="relative mx-auto h-full object-contain"
              />
            </>
          ) : (
            <div className="flex h-full items-center justify-center text-base-content/30">
              <HeroIcon name="hero-film" className="h-10 w-10" />
            </div>
          )}
        </figure>
        <Hover3dZones />
      </button>
      <div className="card-body gap-1 p-3">
        <h3 className="line-clamp-1 text-sm leading-snug font-semibold" title={title}>
          {title}
        </h3>
        {item.year != null && <p className="text-xs text-base-content/60">{item.year}</p>}
        <ItemActions item={item} actions={titles.actions} ignored={false} />
      </div>
    </div>
  );
}

/** A trending widget: its rail of landscape cards, without what the hero shows already. */
export function TrendingRail({
  type,
  hero,
  titles,
}: {
  type: DiscoverMediaType;
  hero: Set<string>;
  titles: Titles;
}) {
  const t = useT();
  const query = useQuery(trendingQuery(type));
  const movie = type === "movie";
  const id = movie ? "trending-movies" : "trending-tv";
  const found = (query.data ?? []).slice(0, RAIL_LIMIT);
  const items = found.filter((item) => !hero.has(item.provider_id)).map(titles.decorate);
  const loading = query.isPending || (query.isFetching && query.isError);
  if (!loading && found.length > 0 && items.length === 0) {
    return null;
  }
  return (
    <div id={`${id}-widget`} className="mb-6 md:mb-8">
      <div className="mb-3 flex items-center justify-between gap-3">
        <h2 className="truncate text-lg font-semibold md:text-xl">
          {movie ? t("Trending Movies") : t("Trending TV Shows")}
        </h2>
        {items.length > 0 && (
          <div className="flex-shrink-0">
            <DetailLink href={`/discover?type=${type}`} className="btn btn-ghost btn-sm">
              {t("View All")} <HeroIcon name="hero-arrow-right" className="ml-1 h-4 w-4" />
            </DetailLink>
          </div>
        )}
      </div>
      {loading ? (
        <PosterCardRailSkeleton id={`${id}-skeleton`} count={RAIL_LIMIT} variant="backdrop" />
      ) : items.length === 0 ? (
        <div className="alert alert-info">
          <HeroIcon name="hero-information-circle" className="h-5 w-5" />
          <span>
            {movie
              ? t("No trending movies available at the moment.")
              : t("No trending TV shows available at the moment.")}
          </span>
        </div>
      ) : (
        <div id={`${id}-rail`}>
          <PosterRail id={`${id}-rail-items`}>
            {items.map((item) => (
              <div
                key={item.provider_id}
                id={`${id}-rail-item-${item.provider_id}`}
                className={`flex-shrink-0 snap-start ${BACKDROP_CARD_FLUID}`}
              >
                <BackdropCard item={item} titles={titles} />
              </div>
            ))}
          </PosterRail>
        </div>
      )}
    </div>
  );
}
