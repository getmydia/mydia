import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../../../api/client";
import { meQuery, type User, useMe } from "../../../app/auth";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import { FoldingRailHeading, MediaRail, RailHeading } from "../../metadata/DiscoverParts";
import { recommendationsQuery, type Titles } from "../../metadata/titles";
import type { Detail } from "./model";

/** `FranchiseComponents.franchise_section/1`: the movies of the same TMDB collection. */
export function FranchiseSection({ item, titles }: { item: Detail; titles: Titles }) {
  const t = useT();
  const { data: franchise } = useQuery({
    queryKey: ["metadata", "franchise", item.id],
    enabled: item.type === "movie" && item.tmdb_id != null,
    retry: false,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/metadata/items/{id}/franchise", {
        params: { path: { id: item.id } },
      });
      if (error) {
        throw new Error("franchise failed", { cause: error });
      }
      return data ?? null;
    },
  });
  if (!franchise) {
    return null;
  }
  const entries = franchise.entries.map((entry) => ({ ...entry, ...titles.decorate(entry) }));
  const owned = entries.filter((entry) => entry.library_item_id).length;
  return (
    <MediaRail
      id="franchise-section"
      header={
        <RailHeading
          title={franchise.name ?? ""}
          badge={
            <span
              className={`badge badge-sm ${owned === entries.length ? "badge-success" : "badge-ghost"}`}
            >
              {t("%{owned} of %{total}", { owned, total: entries.length })}
            </span>
          }
        />
      }
      items={entries}
      actions={titles.actions}
      onSelect={titles.openTitle}
      linkOwned
      isCurrent={(title) =>
        entries.some((entry) => entry.current && entry.provider_id === title.provider_id)
      }
    />
  );
}

/**
 * `RecommendationComponents.recommendations_section/1`. On a show it folds, and stays as the user
 * left it, so a long episode list is not pushed below other titles.
 */
export function Recommendations({ item, titles }: { item: Detail; titles: Titles }) {
  const t = useT();
  const queryClient = useQueryClient();
  const preferences = useMe().data?.preferences as Record<string, unknown> | undefined;
  const [toggled, setToggled] = useState<boolean | null>(null);
  const { data = [] } = useQuery({
    ...recommendationsQuery(`tmdb:${item.tmdb_id}`, item.type),
    enabled: item.tmdb_id != null,
  });
  const save = useMutation({
    mutationFn: async (open: boolean) => {
      const { data: merged, error } = await api.PATCH("/api/v1/accounts/me/preferences", {
        body: { recommendations_expanded: open },
      });
      if (error || !merged) {
        throw new Error("could not save preferences", { cause: error });
      }
      return merged;
    },
    onSuccess: (merged) =>
      queryClient.setQueryData<User | null>(meQuery.queryKey, (u) =>
        u ? { ...u, preferences: merged } : u,
      ),
    onError: () => {
      setToggled(null);
      flash("error", t("Could not save that rail state"));
    },
  });
  const folds = item.type === "tv_show";
  const open = !folds || (toggled ?? preferences?.recommendations_expanded === true);
  const heading = t("More like this");
  return (
    <MediaRail
      id="recommendations-rail"
      header={
        folds ? (
          <FoldingRailHeading
            id="recommendations-rail"
            title={heading}
            count={data.length}
            open={open}
            onToggle={() => {
              setToggled(!open);
              save.mutate(!open);
            }}
          />
        ) : (
          <RailHeading title={heading} />
        )
      }
      open={open}
      items={data.map(titles.decorate)}
      actions={titles.actions}
      onSelect={titles.openTitle}
      linkOwned
    />
  );
}
