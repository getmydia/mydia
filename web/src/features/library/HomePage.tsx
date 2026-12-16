import { useQuery } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useMe } from "../../app/auth";
import { posterUrl } from "../../app/media";
import { useT } from "../../i18n";
import { shortDate, episodeCode } from "./dateNames";
import { Icon } from "./icons";
import { DetailLink } from "./PosterCard";

type Home = components["schemas"]["LibraryHome"];
type Added = components["schemas"]["LibraryRecentlyAdded"];
type Entry = components["schemas"]["LibraryCalendarEntry"];
type T = ReturnType<typeof useT>;

/**
 * The Home widgets this phase ports, in Elixir's `HomeLayout` default order
 * (`library_stats`, `recently_added`, `episodes`; `recently_added_movies` and
 * `recently_added_tv` are off by default). The rest of the catalog (hero,
 * trending, shelves, system health, ...) belongs to later phases and is
 * skipped silently.
 */
const PORTED = ["library_stats", "recently_added", "recently_added_movies", "recently_added_tv", "episodes"] as const;
type Widget = (typeof PORTED)[number];
const DEFAULT_WIDGETS: Widget[] = ["library_stats", "recently_added", "episodes"];

/** `HomeLayout.resolve/2` restricted to the ported widgets: unknown and repeated keys drop out, stored order stays. */
export function resolveWidgets(stored: unknown): Widget[] {
  if (!Array.isArray(stored)) return DEFAULT_WIDGETS;
  const out: Widget[] = [];
  for (const key of stored) {
    if ((PORTED as readonly unknown[]).includes(key) && !out.includes(key as Widget)) out.push(key as Widget);
  }
  return out;
}

export const homeQuery = {
  queryKey: ["library", "home"],
  queryFn: async (): Promise<Home> => {
    const { data, error } = await api.GET("/api/v1/library/home");
    if (error || !data) throw new Error("could not load home", { cause: error });
    return data;
  },
} as const;

export const detailPath = (type: string, id: string) => `/${type === "movie" ? "movies" : "tv"}/${id}`;

function addedCaption(t: T, count: number, fallback: string) {
  return count > 0 ? t.nt("%{count} added this week", "%{count} added this week", count) : fallback;
}

function StatTile({ id, icon, label, value, caption, href }: {
  id: string;
  icon: "film" | "tv";
  label: string;
  value: number;
  caption: string;
  href: string;
}) {
  return (
    <DetailLink href={href} className="block">
      <div id={id} className="card h-full bg-base-100 shadow-sm">
        <div className="card-body">
          <h2 className="card-title">
            <Icon name={icon} className="h-6 w-6 text-primary" /> {label}
          </h2>
          <p className="text-3xl font-bold">{value}</p>
          <p className="text-sm text-base-content/60">{caption}</p>
        </div>
      </div>
    </DetailLink>
  );
}

function LibraryStats({ stats }: { stats: Home["stats"] }) {
  const t = useT();
  const episodes = t.nt("%{count} episode", "%{count} episodes", stats.downloaded_episodes);
  return (
    <div id="library-stats-widget" className="mb-6 grid grid-cols-2 gap-3 md:mb-8 md:gap-4 lg:grid-cols-4">
      <StatTile
        id="stat-tile-movies"
        icon="film"
        label={t("Movies")}
        value={stats.movies}
        caption={addedCaption(t, stats.movies_added_7d, t("Total movies"))}
        href="/movies"
      />
      <StatTile
        id="stat-tile-tv-shows"
        icon="tv"
        label={t("TV Shows")}
        value={stats.tv_shows}
        caption={`${addedCaption(t, stats.tv_shows_added_7d, t("Total series"))} · ${episodes}`}
        href="/tv"
      />
    </div>
  );
}

function Rail({ id, title, entries }: { id: string; title: string; entries: Added[] }) {
  const t = useT();
  if (entries.length === 0) return null;
  return (
    <section id={id} aria-label={title} className="mb-6 md:mb-8">
      <h2 className="mb-3 truncate text-2xl font-bold">{title}</h2>
      <ul className="flex snap-x gap-3 overflow-x-auto pb-2">
        {entries.map((entry, index) => {
          const count = entry.new_episode_count;
          const badge =
            entry.type === "tv_show" && typeof count === "number" && count >= 1
              ? t.nt("%{count} new episode", "%{count} new episodes", count)
              : null;
          return (
            <li
              key={entry.id}
              id={`${id}-item-${entry.id}`}
              className="w-32 flex-shrink-0 snap-start sm:w-36 md:w-40"
            >
              <div className="card h-full bg-base-100 shadow-lg transition-shadow duration-200 hover:shadow-xl">
                <DetailLink href={detailPath(entry.type, entry.id)} label={entry.title}>
                  <figure className="relative aspect-[2/3] overflow-hidden rounded-t-box bg-base-300">
                    <img
                      src={posterUrl(entry.poster_path, "w342")}
                      alt=""
                      loading={index < 6 ? undefined : "lazy"}
                      className="h-full w-full object-cover"
                    />
                    {badge && (
                      <span className="badge badge-primary badge-sm absolute right-1 bottom-1 left-1 justify-center truncate">
                        {badge}
                      </span>
                    )}
                  </figure>
                </DetailLink>
                <div className="card-body p-2">
                  <h3 className="line-clamp-2 text-sm font-semibold" title={entry.title}>
                    {entry.title}
                  </h3>
                </div>
              </div>
            </li>
          );
        })}
      </ul>
    </section>
  );
}

function EpisodeList({ title, icon, entries, showFiles }: {
  title: string;
  icon: "clock" | "calendar";
  entries: Entry[];
  showFiles: boolean;
}) {
  const t = useT();
  return (
    <div className="card bg-base-100 shadow-sm">
      <div className="card-body">
        <h3 className="card-title text-base font-semibold">
          <Icon name={icon} className="h-5 w-5" /> {title}
        </h3>
        <ul className="space-y-2">
          {entries.map((e) => (
            <li key={e.id} className="flex items-start gap-3 rounded p-2 transition-colors hover:bg-base-200">
              <div className="min-w-0 flex-1">
                <p className="truncate text-sm font-medium">{e.media_item_title}</p>
                <p className="text-xs text-base-content/70">
                  {t("S%{season}E%{episode} - %{title}", {
                    season: episodeCode(e).slice(1, 3),
                    episode: episodeCode(e).slice(4),
                    title: e.title ?? "",
                  })}
                </p>
                <p className="text-xs text-base-content/50">{shortDate(t, e.air_date)}</p>
              </div>
              {showFiles &&
                (e.has_files ? (
                  <Icon name="check-circle" className="h-5 w-5 flex-shrink-0 text-success" />
                ) : (
                  <Icon name="arrow-down-tray" className="h-5 w-5 flex-shrink-0 text-warning" />
                ))}
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}

function Episodes({ home }: { home: Home }) {
  const t = useT();
  if (home.episodes_recent.length === 0 && home.episodes_upcoming.length === 0) return null;
  return (
    <section id="episodes-widget" aria-label={t("Your Activity")} className="mb-6 md:mb-8">
      <h2 className="mb-3 text-lg font-semibold md:mb-4 md:text-xl">{t("Your Activity")}</h2>
      <div className="grid grid-cols-1 gap-3 md:gap-4 lg:grid-cols-2">
        {home.episodes_recent.length > 0 && (
          <EpisodeList title={t("Recently Aired")} icon="clock" entries={home.episodes_recent} showFiles />
        )}
        {home.episodes_upcoming.length > 0 && (
          <EpisodeList title={t("Coming Soon")} icon="calendar" entries={home.episodes_upcoming} showFiles={false} />
        )}
      </div>
    </section>
  );
}

function renderWidget(key: Widget, home: Home, t: T) {
  switch (key) {
    case "library_stats":
      return <LibraryStats stats={home.stats} />;
    case "recently_added":
      return <Rail id="recently-added-rail" title={t("Recently Added")} entries={home.recently_added} />;
    case "recently_added_movies":
      return (
        <Rail id="recently-added-movies-rail" title={t("Recently Added Movies")} entries={home.recently_added_movies} />
      );
    case "recently_added_tv":
      return (
        <Rail id="recently-added-tv-rail" title={t("Recently Added TV Shows")} entries={home.recently_added_tv} />
      );
    case "episodes":
      return <Episodes home={home} />;
  }
}

/** `/`: the library-backed Home widgets, in the order of the `home_widgets` preference. */
export function HomePage() {
  const t = useT();
  const me = useMe();
  const home = useQuery(homeQuery);
  const stored = me.data?.preferences.home_widgets;
  const widgets = resolveWidgets(stored);
  const data = home.data;
  return (
    <div>
      <div className="mb-6">
        <h1 className="text-3xl font-bold">{t("Welcome to Mydia")}</h1>
        <p className="mt-1 text-base-content/70">{t("Your personal media management system")}</p>
      </div>

      {data && (
        <div id="home-widgets">
          {widgets.map((key) => (
            <div key={key} id={`home-widget-${key}`} className="min-w-0">
              {renderWidget(key, data, t)}
            </div>
          ))}
        </div>
      )}

      {Array.isArray(stored) && stored.length === 0 && (
        <div id="home-empty" className="px-4 py-16 text-center">
          <h2 className="mb-2 text-xl font-bold">{t("Your Home is empty")}</h2>
          <p className="mx-auto max-w-md text-base-content/70">
            {t("All sections are currently hidden. Choose which widgets to show to customize your dashboard.")}
          </p>
        </div>
      )}

      {data && data.stats.movies === 0 && data.stats.tv_shows === 0 && (
        <div role="note" className="alert alert-info mt-4">
          <div>
            <p className="font-semibold">{t("Getting Started")}</p>
            <p className="text-sm">{t("Your media library is empty. Start by adding movies or TV shows.")}</p>
          </div>
        </div>
      )}
    </div>
  );
}
