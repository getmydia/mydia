import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

beforeEach(() => vi.useFakeTimers({ toFake: ["Date"], now: new Date("2026-12-15T12:00:00Z") }));
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const SEVERANCE = "00000000-0000-4000-8000-00000000e202";
const MATRIX = "00000000-0000-4000-8000-00000000e101";

const entry = (over: Record<string, unknown>) => ({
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

function base(role: "admin" | "readonly" | "guest" = "admin", extra = {}) {
  const me = user(role);
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": {
      body: { ...me, preferences: { ...me.preferences, time_zone: "UTC", week_start: "monday" } },
    },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 1 } },
    "GET /api/v1/library/calendar": {
      body: [
        entry({}),
        entry({
          id: MATRIX,
          type: "movie",
          air_date: "2026-12-24",
          title: null,
          media_item_id: MATRIX,
          media_item_title: "The Matrix",
          media_item_type: "movie",
          monitored: false,
        }),
      ],
    },
    "GET /api/v1/library/calendar/missing": {
      body: {
        entries: [
          entry({
            id: "m1",
            air_date: "2026-12-10",
            status: "missing",
            media_item_title: "Breaking Bad",
          }),
        ],
        total: 3,
      },
    },
    "GET /api/v1/accounts/me/calendar-feed": { body: { enabled: false } },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

const calendarCalls = (calls: Call[]) =>
  calls.filter((c) => c.path.startsWith("/api/v1/library/calendar?"));

test("agenda_lists_days_with_entries_and_today_in_the_user_zone", async () => {
  const calls = stubApi(base());
  renderApp("/calendar");
  expect(await screen.findByRole("heading", { name: "Calendar" })).toBeInTheDocument();
  const upcoming = await screen.findByRole("link", { name: /Severance/ });
  expect(upcoming).toHaveAttribute("href", `/tv/${SEVERANCE}`);
  expect(upcoming).toHaveTextContent("S02E01 - Hello, Ms. Cobel");
  const movie = screen.getByRole("link", { name: /The Matrix/ });
  expect(movie).toHaveAttribute("href", `/movies/${MATRIX}`);
  expect(movie).toHaveAttribute("data-monitored", "false");
  expect(movie).toHaveTextContent("Movie");
  // Agenda starts today, 14 days; today is listed even when empty.
  const q = new URL(calendarCalls(calls)[0]!.path, "http://x").searchParams;
  expect(q.get("from")).toBe("2026-12-15");
  expect(q.get("to")).toBe("2026-12-28");
  expect(q.get("type")).toBeNull();
  expect(screen.getByRole("region", { name: "Tuesday, December 15" })).toHaveTextContent(
    "Nothing airing today",
  );
  expect(screen.getByRole("heading", { name: "Dec 15, 2026 - Dec 28, 2026" })).toBeInTheDocument();
});

test("url_params_drive_the_range_filters_and_steps", async () => {
  const calls = stubApi(base());
  const { router } = renderApp("/calendar?view=week&date=2026-12-23&type=tv_show&monitored=1");
  await screen.findByRole("heading", { name: "Calendar" });
  await waitFor(() => expect(calendarCalls(calls).length).toBeGreaterThan(0));
  const q = new URL(calendarCalls(calls)[0]!.path, "http://x").searchParams;
  expect(q.get("from")).toBe("2026-12-21");
  expect(q.get("to")).toBe("2026-12-27");
  expect(q.get("type")).toBe("tv_show");
  expect(q.get("monitored")).toBe("true");

  fireEvent.click(screen.getByRole("link", { name: "Next" }));
  await waitFor(() =>
    expect(router.state.location.search).toMatchObject({ view: "week", date: "2026-12-30" }),
  );
  fireEvent.click(screen.getByRole("link", { name: "Today" }));
  await waitFor(() => expect(router.state.location.search).not.toHaveProperty("date"));
  fireEvent.change(screen.getByRole("combobox", { name: "Filter by media type" }), {
    target: { value: "all" },
  });
  await waitFor(() => expect(router.state.location.search).not.toHaveProperty("type"));
});

test("missing_panel_is_agenda_and_editors_only", async () => {
  stubApi(base("admin"));
  const first = renderApp("/calendar");
  const panel = await screen.findByText(
    "Aired in the last 30 days, monitored, and not downloaded.",
  );
  expect(panel).toBeInTheDocument();
  expect(screen.getByText("Breaking Bad")).toBeInTheDocument();
  expect(screen.getByText("Showing 1 of 3 missing items.")).toBeInTheDocument();
  await first.router.navigate({ href: "/calendar?view=month" });
  await waitFor(() =>
    expect(
      screen.queryByText("Aired in the last 30 days, monitored, and not downloaded."),
    ).toBeNull(),
  );
});

test("readonly_user_never_asks_for_missing", async () => {
  const calls = stubApi(base("readonly"));
  renderApp("/calendar");
  await screen.findByRole("link", { name: /Severance/ });
  expect(
    screen.queryByText("Aired in the last 30 days, monitored, and not downloaded."),
  ).toBeNull();
  expect(calls.some((c) => c.path.startsWith("/api/v1/library/calendar/missing"))).toBe(false);
  expect(document.getElementById("missing-search-all")).toBeNull();
});

test("guest_user_never_sees_missing_search_controls", async () => {
  const calls = stubApi(base("guest"));
  renderApp("/calendar");
  await screen.findByRole("link", { name: /Severance/ });
  expect(
    screen.queryByText("Aired in the last 30 days, monitored, and not downloaded."),
  ).toBeNull();
  expect(document.getElementById("missing-search-all")).toBeNull();
  expect(document.querySelector('[id^="missing-search-"]')).toBeNull();
  expect(calls.some((c) => c.path.startsWith("/api/v1/library/calendar/missing"))).toBe(false);
});

test("subscribe_shows_the_feed_url_once_in_component_state", async () => {
  const calls = stubApi(
    base("admin", {
      "PUT /api/v1/accounts/me/calendar-feed": {
        body: { url: "https://placeholder.example/calendar/feed/tok123.ics" },
      },
      "DELETE /api/v1/accounts/me/calendar-feed": { status: 204 },
    }),
  );
  const { queryClient } = renderApp("/calendar");
  fireEvent.click(await screen.findByRole("button", { name: "Subscribe" }));
  fireEvent.click(await screen.findByRole("button", { name: "Generate link" }));
  const input = await screen.findByLabelText("Calendar feed URL");
  // The configured host is replaced by the browser's own origin.
  expect(input).toHaveValue(`${window.location.origin}/calendar/feed/tok123.ics`);
  expect(calls.filter((c) => c.method === "PUT")).toHaveLength(1);
  expect(
    JSON.stringify(
      queryClient
        .getMutationCache()
        .getAll()
        .map((m) => m.state),
    ),
  ).not.toContain("tok123");
  expect(screen.getByRole("button", { name: "Regenerate" })).toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Turn off" }));
  await screen.findByText("The feed is off. Generate a link to turn it on.");
  expect(screen.queryByLabelText("Calendar feed URL")).toBeNull();
  expect(
    within(screen.getByRole("dialog")).getByRole("button", { name: "Generate link" }),
  ).toBeInTheDocument();
});

test("generating_in_a_stale_tab_keeps_the_link_in_use", async () => {
  const calls = stubApi(
    base("admin", {
      "PUT /api/v1/accounts/me/calendar-feed": {
        status: 409,
        body: { error: { code: "conflict", message: "The calendar feed already has a link" } },
      },
    }),
  );
  renderApp("/calendar");
  fireEvent.click(await screen.findByRole("button", { name: "Subscribe" }));
  fireEvent.click(await screen.findByRole("button", { name: "Generate link" }));
  expect(await screen.findByRole("button", { name: "Regenerate" })).toBeInTheDocument();
  expect(screen.queryByLabelText("Calendar feed URL")).toBeNull();
  expect(screen.queryByText("Something went wrong")).toBeNull();
  expect(calls.some((c) => c.method === "POST")).toBe(false);
});

test("feed_failures_are_shown_in_the_panel", async () => {
  stubApi(
    base("admin", {
      "GET /api/v1/accounts/me/calendar-feed": { body: { enabled: true } },
      "POST /api/v1/accounts/me/calendar-feed": {
        status: 500,
        body: { error: { code: "internal", message: "internal error" } },
      },
      "DELETE /api/v1/accounts/me/calendar-feed": {
        status: 500,
        body: { error: { code: "internal", message: "internal error" } },
      },
    }),
  );
  vi.spyOn(window, "confirm").mockReturnValue(true);
  renderApp("/calendar");
  fireEvent.click(await screen.findByRole("button", { name: "Subscribe" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(await within(dialog).findByRole("button", { name: "Turn off" }));
  expect(await within(dialog).findByText("Something went wrong")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Regenerate" }));
  await waitFor(() => expect(within(dialog).getByText("Something went wrong")).toBeInTheDocument());
  expect(within(dialog).queryByText("Could not create the key")).toBeNull();
  expect(within(dialog).getByRole("button", { name: "Turn off" })).toBeInTheDocument();
});

test("missing_row_search_flashes_queued_conflict_missing_and_failure", async () => {
  const calls = stubApi(
    base("admin", {
      "POST /api/v1/library/calendar/missing/search": [
        { body: { queued: true, conflict: false, job_id: 1 } },
        { body: { queued: true, conflict: true, job_id: 1 } },
        {
          status: 404,
          body: { error: { code: "not_found", message: "That item is no longer missing" } },
        },
        { status: 500, body: { error: { code: "internal", message: "internal error" } } },
      ],
    }),
  );
  renderApp("/calendar");
  await screen.findByText("Breaking Bad");
  expect(document.getElementById("missing-queued-episode-m1")).toBeNull();
  const button = document.getElementById("missing-search-episode-m1")!;
  expect(button).toHaveTextContent("Search");

  fireEvent.click(button);
  await waitFor(() =>
    expect(
      calls.find((c) => c.method === "POST" && c.path === "/api/v1/library/calendar/missing/search")
        ?.body,
    ).toEqual({
      type: "episode",
      id: "m1",
    }),
  );
  expect(await screen.findByText("Searching for Breaking Bad")).toBeInTheDocument();
  expect(document.getElementById("missing-queued-episode-m1")).toHaveTextContent("Queued");
  expect(document.getElementById("missing-search-episode-m1")).toHaveTextContent("Search again");

  fireEvent.click(document.getElementById("missing-search-episode-m1")!);
  expect(await screen.findByText("Already searching for these items")).toBeInTheDocument();
  fireEvent.click(document.getElementById("missing-search-episode-m1")!);
  expect(await screen.findByText("That item is no longer missing")).toBeInTheDocument();
  fireEvent.click(document.getElementById("missing-search-episode-m1")!);
  expect(await screen.findByText("Could not queue the search")).toBeInTheDocument();
  const posts = calls.filter(
    (c) => c.method === "POST" && c.path === "/api/v1/library/calendar/missing/search",
  );
  expect(posts).toHaveLength(4);
  expect(posts.every((c) => c.headers.get("x-mydia-csrf") === "1")).toBe(true);
});

test("missing_search_all_marks_rows_queued_and_flashes_elixir_counts", async () => {
  const calls = stubApi(
    base("admin", {
      "POST /api/v1/library/calendar/missing/search-all": [
        { body: { queued: 2, already_queued: 0, total: 3 } },
        { body: { queued: 0, already_queued: 3, total: 3 } },
        { body: { queued: 1, already_queued: 0, total: 1 } },
        { status: 500, body: { error: { code: "internal", message: "internal error" } } },
      ],
    }),
  );
  renderApp("/calendar");
  await screen.findByText("Breaking Bad");
  const all = document.getElementById("missing-search-all")!;
  expect(all).toHaveTextContent("Search all missing");
  fireEvent.click(all);
  expect(await screen.findByText("Searching for 2 missing items")).toBeInTheDocument();
  expect(document.getElementById("missing-queued-episode-m1")).toHaveTextContent("Queued");

  fireEvent.click(document.getElementById("missing-search-all")!);
  expect(await screen.findByText("Already searching for these items")).toBeInTheDocument();
  fireEvent.click(document.getElementById("missing-search-all")!);
  expect(await screen.findByText("Searching for 1 missing item")).toBeInTheDocument();
  fireEvent.click(document.getElementById("missing-search-all")!);
  await waitFor(() =>
    expect(
      calls.filter(
        (c) => c.method === "POST" && c.path === "/api/v1/library/calendar/missing/search-all",
      ),
    ).toHaveLength(4),
  );
  expect(await screen.findByText("Could not queue the search")).toBeInTheDocument();

  const posts = calls.filter(
    (c) => c.method === "POST" && c.path === "/api/v1/library/calendar/missing/search-all",
  );
  expect(posts).toHaveLength(4);
  expect(posts.every((c) => c.body === undefined)).toBe(true);
});
