import { fireEvent, screen, waitFor, within } from "@testing-library/react";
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
        stats: {
          movies: 1,
          tv_shows: 1,
          movies_added_7d: 1,
          tv_shows_added_7d: 0,
          downloaded_episodes: 3,
        },
        episodes_recent: [
          episode({
            id: "r1",
            title: "Half Loop",
            air_date: "2026-12-14",
            has_files: true,
            status: "downloaded",
          }),
        ],
        episodes_upcoming: [episode({})],
      },
    },
  } as Parameters<typeof stubApi>[0];
}

test("home_renders_recently_added_with_new_episode_badge", async () => {
  stubApi(home());
  renderApp("/");
  expect(await screen.findByRole("heading", { name: "Welcome to Mydia" })).toBeInTheDocument();
  expect(document.title).toBe("Home · Mydia");
  expect(screen.getByRole("button", { name: "Edit Home" })).toBeInTheDocument();
  const rail = await waitFor(() => {
    const el = document.getElementById("recently-added-rail");
    if (!el) {
      throw new Error("rail missing");
    }
    return el;
  });
  expect(within(rail).getByRole("heading", { name: "Recently Added" })).toBeInTheDocument();
  const cards = [...rail.querySelectorAll("[id^='recently-added-rail-item-']")] as HTMLElement[];
  expect(cards).toHaveLength(2);
  expect(within(cards[0]!).getByText("Severance")).toBeInTheDocument();
  expect(within(cards[0]!).getByRole("link")).toHaveAttribute("href", `/media/${SEVERANCE}`);
  expect(within(cards[0]!).getByText("2 new episodes")).toBeInTheDocument();
  expect(within(cards[1]!).getByRole("link")).toHaveAttribute("href", `/media/${MATRIX}`);
  // A movie's arrival is the card itself: no badge.
  expect(within(cards[1]!).queryByText(/new episode/)).toBeNull();
  // Widgets outside the default order are not shown.
  expect(document.getElementById("recently-added-movies-rail")).toBeNull();
  // Library stats and the activity lists.
  expect(screen.getByText("1 added this week")).toBeInTheDocument();
  expect(screen.getByText(/3 episodes/)).toBeInTheDocument();
  expect(screen.getByText("Coming Soon")).toBeInTheDocument();
  expect(screen.getByText("S02E01 - Hello, Ms. Cobel")).toBeInTheDocument();
});

test("home_activity_tiles_scroll_and_link_to_their_show", async () => {
  stubApi(home());
  renderApp("/");
  await screen.findByText("Coming Soon");
  for (const [tile, id] of [
    ["recent-episodes", "r1"],
    ["upcoming-episodes", "00000000-0000-4000-8000-00000000e323"],
  ]) {
    expect(document.getElementById(`${tile}-list`)).toHaveClass("max-h-80", "overflow-y-auto");
    const row = document.getElementById(`${tile}-episode-${id}`) as HTMLElement;
    expect(within(row).getByRole("link")).toHaveAttribute("href", `/media/${SEVERANCE}`);
  }
});

test("home_follows_the_home_widgets_preference", async () => {
  stubApi(
    home({ home_widgets: ["episodes", "hero", "recently_added_tv", "recently_added_tv", "bogus"] }),
  );
  renderApp("/");
  await waitFor(() => expect(document.getElementById("recently-added-tv-rail")).not.toBeNull());
  const keys = [...document.querySelectorAll("[id^='home-widget-']")].map((e) => e.id);
  // Unknown and repeated keys are dropped; the rest keep the stored order.
  expect(keys).toEqual([
    "home-widget-episodes",
    "home-widget-hero",
    "home-widget-recently_added_tv",
  ]);
});

test("home_edit_modal_toggles_and_saves_widgets", async () => {
  const calls = stubApi({
    ...home({ home_widgets: ["recently_added"] }),
    "PATCH /api/v1/accounts/me/preferences": { body: {} },
  });
  renderApp("/");
  fireEvent.click(await screen.findByRole("button", { name: "Edit Home" }));
  const modal = await screen.findByRole("dialog");
  expect(within(modal).getByText("Customize Home")).toBeInTheDocument();
  fireEvent.click(within(modal).getByRole("checkbox", { name: /Library stats/ }));
  await waitFor(() => expect(calls.some((c) => c.method === "PATCH")).toBe(true));
  const sent = calls.find((c) => c.method === "PATCH")?.body as { home_widgets: string[] };
  expect(sent.home_widgets).toEqual(["recently_added", "library_stats"]);
});

test("home_quick_actions_route_to_discover_and_requests", async () => {
  stubApi({
    ...home({ home_widgets: ["quick_actions"] }),
    "GET /api/v1/requests/stats": {
      body: { pending: 2, approved: 0, rejected: 0, total: 2, users: [] },
    },
  });
  renderApp("/");
  const addMovie = await waitFor(() => {
    const el = document.getElementById("qa-add-movie");
    if (!el) {
      throw new Error("quick actions missing");
    }
    return el;
  });
  expect(addMovie).toHaveAttribute("href", "/discover?type=movie");
  expect(document.getElementById("qa-add-tv")).toHaveAttribute("href", "/discover?type=tv_show");
  expect(document.getElementById("qa-import")).toHaveAttribute("href", "/import");
  await waitFor(() =>
    expect(document.getElementById("qa-pending-requests")).toHaveAttribute(
      "href",
      "/admin/requests",
    ),
  );
});

test("home_guest_quick_actions_route_to_discover_and_my_requests", async () => {
  const guest = user("guest");
  stubApi({
    ...home({ home_widgets: ["quick_actions"] }),
    "GET /api/v1/accounts/me": {
      body: { ...guest, preferences: { ...guest.preferences, home_widgets: ["quick_actions"] } },
    },
  });
  renderApp("/");
  const requestMovie = await waitFor(() => {
    const el = document.getElementById("qa-request-movie");
    if (!el) {
      throw new Error("guest quick actions missing");
    }
    return el;
  });
  expect(requestMovie).toHaveAttribute("href", "/discover?type=movie");
  expect(document.getElementById("qa-request-tv")).toHaveAttribute(
    "href",
    "/discover?type=tv_show",
  );
  expect(document.getElementById("qa-my-requests")).toHaveAttribute("href", "/requests");
});

test("home_duplicates_tile_reads_the_count_and_never_the_plan", async () => {
  const calls = stubApi({
    ...home({ home_widgets: ["system_health"] }),
    "GET /api/v1/library/duplicates/count": { body: { count: 3 } },
  });
  renderApp("/");
  await waitFor(() =>
    expect(document.getElementById("health-tile-duplicates")).toHaveTextContent("3 to review"),
  );
  expect(calls.some((c) => c.path.includes("/duplicates/plan"))).toBe(false);
});
