import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../../../api/client";
import { useMe } from "../../../app/auth";
import { useT } from "../../../i18n";
import { countryFlag, countryName, validCountry } from "../../metadata/countries";
import { MediaRail } from "../../metadata/DiscoverParts";
import { savedServices, sourcesFor } from "../../metadata/regional";
import { discoverKey, type Titles } from "../../metadata/titles";
import { HeroIcon } from "../HeroIcon";
import { DetailLink } from "../PosterCard";
import { PosterCardRailSkeleton } from "../Rails";
import { RAIL_LIMIT } from "./TrendingRail";

/** `RegionalComponents.regional_widget/1`: what is playing in the user's country. */
export function Regional({ titles }: { titles: Titles }) {
  const t = useT();
  const preferences = useMe().data?.preferences as Record<string, unknown> | undefined;
  const stored = preferences?.discover_home_country;
  const country = validCountry(stored) ? stored : null;
  const sources = sourcesFor(
    country,
    savedServices(preferences?.discover_streaming_services),
    "movie",
  );
  const [picked, setPicked] = useState<string | null>(null);
  const selected = (sources.find((s) => s.param === picked) ?? sources[0])?.param;
  const query = useQuery({
    queryKey: [...discoverKey, "regional", country, selected],
    enabled: !!country && !!selected,
    retry: false,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/metadata/regional/titles", {
        params: { query: { country: country ?? "", source: selected ?? "" } },
      });
      if (error || !data) {
        throw new Error("could not load the country's titles", { cause: error });
      }
      return data;
    },
  });
  if (!country) {
    return (
      <div id="regional-widget" className="mb-6 md:mb-8">
        <div className="card bg-base-200">
          <div className="card-body flex-row items-center justify-between gap-4 py-4">
            <p>{t("Set your country to see what's playing near you.")}</p>
            <DetailLink
              id="regional-set-country"
              href="/discover"
              className="btn btn-primary btn-sm"
            >
              {t("Choose country")}
            </DetailLink>
          </div>
        </div>
      </div>
    );
  }
  return (
    <div id="regional-widget" className="mb-6 md:mb-8">
      <div className="mb-3 flex items-center justify-between gap-3">
        <h2 className="truncate text-lg font-semibold md:text-xl">
          <span aria-hidden="true">{countryFlag(country)}</span>{" "}
          {t("In %{country}", { country: countryName(country) })}
        </h2>
        <DetailLink
          id="regional-view-all"
          href={`/discover?category=home&source=${selected}`}
          className="btn btn-ghost btn-sm"
        >
          {t("View All")} <HeroIcon name="hero-arrow-right" className="ml-1 h-4 w-4" />
        </DetailLink>
      </div>
      <div id="regional-chips" className="mb-3 flex flex-wrap gap-2">
        {sources.map((source) => (
          <button
            key={source.param}
            id={`regional-chip-${source.param}`}
            type="button"
            aria-pressed={source.param === selected}
            className={`btn btn-sm ${source.param === selected ? "btn-primary" : "btn-ghost"}`}
            onClick={() => setPicked(source.param)}
          >
            {source.kind === "in_cinemas"
              ? t("In cinemas")
              : source.kind === "coming_soon"
                ? t("Coming soon")
                : source.name}
          </button>
        ))}
      </div>
      {query.isError ? (
        <div id="regional-error" className="alert alert-info">
          <HeroIcon name="hero-information-circle" className="h-5 w-5" />
          <span>{t("Could not load these titles right now.")}</span>
        </div>
      ) : !query.data ? (
        <PosterCardRailSkeleton id="regional-skeleton" count={RAIL_LIMIT} />
      ) : query.data.length === 0 ? (
        <p className="py-4 text-sm text-base-content/60">{t("Nothing here right now.")}</p>
      ) : (
        <MediaRail
          id="regional-rail"
          items={query.data.map(titles.decorate)}
          actions={titles.actions}
          onSelect={titles.openTitle}
          fluid
        />
      )}
    </div>
  );
}
