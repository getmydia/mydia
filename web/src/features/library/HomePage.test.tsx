import { screen, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const SEVERANCE = "00000000-0000-4000-8000-00000000e202";
const MATRIX = "00000000-0000-4000-8000-00000000e101";

const tv = {
  id: SEVERANCE,
  type: "tv_show",
  title: "Severance",
  year: 2022,
  poster_path: "/sev.jpg",
  content_added_at: "2026-12-14T10:00:00Z",
  new_episode_count: 2,
};
const movie = {
  id: MATRIX,
  type: "movie",
  title: "The Matrix",
  year: 1999,
  poster_path: null,
  content_added_at: "2026-12-13T10:00:00Z",
  new_episode_count: null,
};
const episode = (over: Record<string, unknown>) => ({
  id: "00000000-0000-4000-8000-00000000e323",
  type: "episode",
  air_date: "2026-12-22",
  title: "Hello, Ms. Cobel",
  season_number: 2,
  episode_number: 1,
  media_item_id: SEVERANCE,
  media_item_title: "Severance",
  media_item_type: "tv_show",
  has_files: false,
  has_downloads: false,
  monitored: true,
  status: "upcoming",
  ...over,
});

function home(prefs: Record<string, unknown> = {}) {
  const me = user("admin");
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: { ...me, preferences: { ...me.preferences, ...prefs } } },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 1 } },
    "GET /api/v1/library/home": {
      body: {
        recently_added: [tv, movie],
        recently_added_movies: [movie],
        recently_added_tv: [tv],
        stats: { movies: 1, tv_shows: 1, movies_added_7d: 1, tv_shows_added_7d: 0, downloaded_episodes: 3 },
        episodes_recent: [episode({ id: "r1", title: "Half Loop", air_date: "2026-12-14", has_files: true, status: "downloaded" })],
        episodes_upcoming: [episode({})],
      },
    },
  } as Parameters<typeof stubApi>[0];
}

test("home_renders_recently_added_with_new_episode_badge", async () => {
  stubApi(home());
  renderApp("/");
  expect(await screen.findByRole("heading", { name: "Welcome to Mydia" })).toBeInTheDocument();
  const rail = await screen.findByRole("region", { name: "Recently Added" });
  const cards = within(rail).getAllByRole("listitem");
  expect(cards).toHaveLength(2);
  expect(within(cards[0]!).getByRole("link", { name: "Severance" })).toHaveAttribute("href", `/tv/${SEVERANCE}`);
  expect(within(cards[0]!).getByText("2 new episodes")).toBeInTheDocument();
  expect(within(cards[1]!).getByRole("link", { name: "The Matrix" })).toHaveAttribute("href", `/movies/${MATRIX}`);
  // A movie's arrival is the card itself: no badge.
  expect(within(cards[1]!).queryByText(/new episode/)).toBeNull();
  // Widgets outside the default order are not shown.
  expect(screen.queryByRole("region", { name: "Recently Added Movies" })).toBeNull();
  // Library stats and the activity lists.
  expect(screen.getByText("1 added this week")).toBeInTheDocument();
  expect(screen.getByText(/3 episodes/)).toBeInTheDocument();
  expect(screen.getByText("Coming Soon")).toBeInTheDocument();
  expect(screen.getByText("S02E01 - Hello, Ms. Cobel")).toBeInTheDocument();
});

test("home_follows_the_home_widgets_preference", async () => {
  stubApi(home({ home_widgets: ["episodes", "hero", "recently_added_tv", "recently_added_tv", "bogus"] }));
  renderApp("/");
  await screen.findByRole("region", { name: "Recently Added TV Shows" });
  const keys = [...document.querySelectorAll("[id^='home-widget-']")].map((e) => e.id);
  // Unported widgets are skipped silently; the rest keep the stored order.
  expect(keys).toEqual(["home-widget-episodes", "home-widget-recently_added_tv"]);
});
