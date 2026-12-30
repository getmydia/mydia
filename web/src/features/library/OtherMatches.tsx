import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { useT } from "../../i18n";
import { sectionsQuery } from "../collections/api";
import { HeroIcon } from "../collections/heroIcons";
import {
  DEFAULT_SORT,
  EXACT_LISTING,
  FIRST_PAGE,
  type ListingKind,
  type ListingSearch,
  toSearch,
} from "./listingParams";
import { BASE_PATH, type Filters, fetchSlice } from "./listingQuery";
import type { Row } from "./PosterCard";

/** Cards shown per page; the rest are behind its "See all" link. */
const MATCHES_SHOWN = 12;

/** One other library page with titles matching the search. */
export type MatchGroup = {
  key: string;
  /** The section's name; the built-in pages are named by `kind`. */
  name: string | null;
  kind: ListingKind;
  icon: string;
  /** The page and its search, with the current page's search and filters. */
  to: string;
  search: ListingSearch;
  rows: Row[];
  total: number;
};

type Source = Pick<MatchGroup, "key" | "name" | "kind" | "icon"> & { sectionId?: string };

/** The page's own listing: a section's id, else its kind. */
const pageOf = (kind: ListingKind, sectionId?: string) => sectionId ?? kind;

/**
 * Titles that match the search but are listed on another page: Movies, TV
 * Shows, or a section that keeps its items out of those two. A section that
 * does not is left out, since its items are on one of the pages anyway.
 *
 * Only title matches count: a word from the overview matches much of a
 * library. The library filter is dropped, as it only offers this page's.
 */
export function useOtherMatches(kind: ListingKind, filters: Filters, sectionId?: string) {
  const queryClient = useQueryClient();
  const page = pageOf(kind, sectionId);
  const searching = filters.q.trim() !== "";
  const f: Filters = { ...filters, library: null, letter: null, sort: DEFAULT_SORT };
  const query = useQuery({
    // Under "library", so what refreshes the listing refreshes these too.
    queryKey: ["library", "other-matches", page, f],
    enabled: searching,
    queryFn: async (): Promise<MatchGroup[]> => {
      const sections = await queryClient.fetchQuery(sectionsQuery);
      // Sections first: they hold what is missing from this page.
      const all: Source[] = [
        ...sections
          .filter((s) => s.exclusive)
          .map((s) => ({
            key: s.id,
            name: s.name,
            kind: "movies" as const,
            icon: s.sidebar_icon || "hero-squares-2x2",
            sectionId: s.id,
          })),
        { key: "movies", name: null, kind: "movies", icon: "hero-film" },
        { key: "tv", name: null, kind: "tv", icon: "hero-tv" },
      ];
      const sources = all.filter((s) => s.key !== page);
      const found = await Promise.all(
        sources.map((s) => fetchSlice(s.kind, f, 0, FIRST_PAGE, s.sectionId)),
      );
      return sources.map((source, i) => {
        const { rows = [], total = 0, description_match_start } = found[i] ?? {};
        const titles = description_match_start ?? total;
        return {
          key: source.key,
          name: source.name,
          kind: source.kind,
          icon: source.icon,
          to: source.sectionId ? `/sections/${source.sectionId}` : BASE_PATH[source.kind],
          search: toSearch({ ...f, shown: FIRST_PAGE }),
          rows: rows.slice(0, titles),
          total: titles,
        };
      });
    },
    // Keeps the last matches while typing, but never another page's.
    placeholderData: (previous, last) => (last?.queryKey[2] === page ? previous : undefined),
  });
  return searching ? (query.data ?? []) : [];
}

/**
 * Drops rows already on screen, in the listing (`shown`) or an earlier group,
 * and cuts each group to the cards it shows. A group whose remaining matches
 * are all past the rows fetched keeps its link but shows no count: overlapping
 * sections may have those on screen too.
 */
export function withoutShown(groups: MatchGroup[], shown: Iterable<string>): MatchGroup[] {
  const seen = new Set(shown);
  return groups.flatMap((group) => {
    const left = group.rows.filter((row) => !seen.has(row.id));
    const total = group.total - (group.rows.length - left.length);
    const rows = left.slice(0, MATCHES_SHOWN);
    for (const row of rows) {
      seen.add(row.id);
    }
    return total > 0 ? [{ ...group, rows, total }] : [];
  });
}

/** The matches of other pages, one block per page. `children` draws a block's rows. */
export function OtherMatches({
  groups,
  children,
}: {
  groups: MatchGroup[];
  children: (rows: Row[], label: string) => ReactNode;
}) {
  const t = useT();
  return (
    <section
      id="other-matches"
      aria-labelledby="other-matches-heading"
      className="mb-6 rounded-box border border-base-300 bg-base-200/40 p-4 md:mb-8"
    >
      <h2 id="other-matches-heading" className="mb-4 text-lg font-semibold">
        {t("Also in your library")}
      </h2>
      <div className="flex flex-col gap-6">
        {groups.map((group) => {
          const label = group.name ?? (group.kind === "movies" ? t("Movies") : t("TV Shows"));
          return (
            <div key={group.key}>
              <div className="mb-3 flex items-center gap-2">
                <HeroIcon name={group.icon} className="h-5 w-5 text-primary" />
                <h3 className="font-medium">{label}</h3>
                {group.rows.length > 0 && (
                  <span className="text-sm tabular-nums text-base-content/60">{group.total}</span>
                )}
                <Link
                  to={group.to as never}
                  search={group.search as never}
                  state={EXACT_LISTING as never}
                  aria-label={t("See all matches in %{page}", { page: label })}
                  className="link link-hover ml-auto text-sm text-primary"
                >
                  {t("See all")}
                </Link>
              </div>
              {group.rows.length > 0 && children(group.rows, label)}
            </div>
          );
        })}
      </div>
    </section>
  );
}
