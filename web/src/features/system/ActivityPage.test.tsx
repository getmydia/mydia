import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const ITEM = "00000000-0000-4000-8000-00000000e201";

function activity(over: Record<string, unknown> = {}) {
  return {
    id: "00000000-0000-4000-8000-0000000000a1",
    category: "media",
    type: "media_item.updated",
    actor_type: "user",
    actor_id: "00000000-0000-4000-8000-000000000001",
    actor_label: "User",
    resource_type: "media_item",
    resource_id: ITEM,
    severity: "info",
    metadata: {
      title: "Breaking Bad",
      media_type: "tv_show",
      reason: "Monitoring disabled",
      changes: { monitored: { old: true, new: false } },
    },
    inserted_at: new Date(Date.now() - 5 * 60_000).toISOString(),
    ...over,
  };
}

const ALL_CHIPS = [
  "all",
  "media",
  "downloads",
  "requests",
  "search",
  "system",
  "playback",
  "plugin",
  "errors",
];

function page(items: unknown[], extra: Record<string, unknown> = {}) {
  return { body: { items, has_more: false, categories: ALL_CHIPS, ...extra } };
}

type Routes = Parameters<typeof stubApi>[0];

function base(extra: Routes = {}): Routes {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    ...extra,
  };
}

/** Stands in for the browser's EventSource; `emit` delivers one SSE message. */
class FakeEventSource {
  static last: FakeEventSource | null = null;
  listeners = new Map<string, ((e: MessageEvent) => void)[]>();
  constructor(public url: string) {
    FakeEventSource.last = this;
  }
  addEventListener(type: string, fn: (e: MessageEvent) => void) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), fn]);
  }
  close() {}
  emit(type: string, data: unknown) {
    for (const fn of this.listeners.get(type) ?? []) {
      fn(new MessageEvent(type, { data: JSON.stringify(data) }));
    }
  }
}

const chip = (name: string) =>
  within(screen.getByRole("group", { name: "Category" })).getByRole("button", { name });
const period = (name: string) =>
  within(screen.getByRole("group", { name: "Time period" })).getByRole("button", { name });

const feedRows = () =>
  within(screen.getByRole("list", { name: "Activity Feed" })).queryAllByRole("listitem");

test("activity_filters_update_url_and_query", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/system/activity": (call) =>
        call.path.includes("category=errors")
          ? page([
              activity({
                id: "00000000-0000-4000-8000-0000000000a2",
                type: "job.failed",
                category: "system",
                severity: "error",
                actor_type: "job",
                actor_label: "Library Scan",
                metadata: { job_name: "LibraryScanner", error_message: "boom" },
              }),
            ])
          : page([activity()]),
    }),
  );
  const { router } = renderApp("/activity");
  expect(await screen.findByRole("heading", { name: "Activity Feed" })).toBeInTheDocument();
  // "title: detail", actor label, relative time and category badge.
  const row = await screen.findByText("Updated: Breaking Bad, monitoring disabled (Monitoring)");
  const item = row.closest("li")!;
  expect(within(item).getByText("User")).toBeInTheDocument();
  expect(within(item).getByText("5 minutes ago")).toBeInTheDocument();
  expect(within(item).getByText("media")).toBeInTheDocument();
  // Info rows carry no severity badge.
  expect(within(item).queryByText("info")).not.toBeInTheDocument();
  expect(
    calls.filter((c) => c.path.startsWith("/api/v1/system/activity")).map((c) => c.path),
  ).toEqual(["/api/v1/system/activity?offset=0"]);

  fireEvent.click(chip("Errors"));
  expect(await screen.findByText("Job failed: LibraryScanner (boom)")).toBeInTheDocument();
  expect(router.state.location.search).toEqual({ category: "errors" });
  const failed = screen.getByText("Job failed: LibraryScanner (boom)").closest("li")!;
  expect(within(failed).getByText("error")).toBeInTheDocument();
  expect(within(failed).getByText("Library Scan")).toBeInTheDocument();
  expect(chip("Errors")).toHaveAttribute("aria-pressed", "true");

  fireEvent.click(period("Yesterday"));
  await waitFor(() =>
    expect(router.state.location.search).toEqual({ category: "errors", date: "yesterday" }),
  );
  await waitFor(() =>
    expect(calls.at(-1)?.path).toBe(
      "/api/v1/system/activity?category=errors&date=yesterday&offset=0",
    ),
  );

  // Back to the defaults: both drop out of the URL.
  fireEvent.click(chip("All"));
  await waitFor(() => expect(router.state.location.search).toEqual({ date: "yesterday" }));
  fireEvent.click(period("All"));
  await waitFor(() => expect(router.state.location.search).toEqual({}));
});

test("filters_are_read_from_the_url_and_guests_get_fewer_chips", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/accounts/me": { body: user("guest") },
      "GET /api/v1/system/activity": page([], { categories: ["all", "media", "playback"] }),
    }),
  );
  renderApp("/activity?category=media&date=week");
  expect(await screen.findByText("No events found")).toBeInTheDocument();
  expect(screen.getByText("Try a different time period.")).toBeInTheDocument();
  expect(calls.find((c) => c.path.startsWith("/api/v1/system/activity"))?.path).toBe(
    "/api/v1/system/activity?category=media&date=week&offset=0",
  );
  const chips = within(screen.getByRole("group", { name: "Category" })).getAllByRole("button");
  expect(chips.map((c) => c.textContent)).toEqual(["All", "Media", "Playback"]);
  expect(period("7 Days")).toHaveAttribute("aria-pressed", "true");
});

test("load_more_appends_the_next_page", async () => {
  const first = Array.from({ length: 50 }, (_, i) =>
    activity({
      id: `00000000-0000-4000-8000-0000000001${String(i).padStart(2, "0")}`,
      metadata: { title: `Item ${i}` },
    }),
  );
  const calls = stubApi(
    base({
      "GET /api/v1/system/activity": (call) =>
        call.path.includes("offset=50")
          ? page([
              activity({
                id: "00000000-0000-4000-8000-000000000200",
                metadata: { title: "Older" },
              }),
            ])
          : page(first, { has_more: true }),
    }),
  );
  renderApp("/activity");
  await screen.findByText("Updated: Item 0");
  expect(feedRows()).toHaveLength(50);
  fireEvent.click(screen.getByRole("button", { name: "Load more" }));
  expect(await screen.findByText("Updated: Older")).toBeInTheDocument();
  expect(feedRows()).toHaveLength(51);
  expect(calls.at(-1)?.path).toBe("/api/v1/system/activity?offset=50");
  expect(screen.queryByRole("button", { name: "Load more" })).not.toBeInTheDocument();
});

test("media_update_rows_expand_to_their_changes", async () => {
  stubApi(base({ "GET /api/v1/system/activity": page([activity()]) }));
  renderApp("/activity");
  const row = (
    await screen.findByText("Updated: Breaking Bad, monitoring disabled (Monitoring)")
  ).closest("li")!;
  fireEvent.click(within(row).getByText("View changes"));
  const table = within(row).getByRole("table");
  const cells = within(table)
    .getAllByRole("cell")
    .map((c) => c.textContent);
  expect(cells).toEqual(["Monitoring", "monitored", "not monitored"]);
});

test("live_event_prepended_when_matching_filters", async () => {
  vi.stubGlobal("EventSource", FakeEventSource);
  stubApi(base({ "GET /api/v1/system/activity": page([activity()]) }));
  renderApp("/activity?category=media");
  await screen.findByText("Updated: Breaking Bad, monitoring disabled (Monitoring)");
  const es = FakeEventSource.last!;
  const live = (over: Record<string, unknown>) =>
    es.emit("activity.created", {
      topic: "activity.created",
      at: new Date().toISOString(),
      payload: { event: activity({ inserted_at: new Date().toISOString(), ...over }) },
    });

  // Another category, and a feed-hidden type: both dropped.
  act(() =>
    live({
      id: "00000000-0000-4000-8000-0000000000b1",
      category: "downloads",
      type: "download.completed",
      metadata: { title: "Elsewhere" },
    }),
  );
  act(() =>
    live({
      id: "00000000-0000-4000-8000-0000000000b2",
      type: "smart_space.run",
      metadata: { title: "Hidden" },
    }),
  );
  // A match goes on top. Once it shows, the two before it have been handled too.
  act(() =>
    live({
      id: "00000000-0000-4000-8000-0000000000b3",
      type: "media_item.added",
      metadata: { title: "Akira", media_type: "movie" },
    }),
  );

  await waitFor(() => expect(feedRows()[0]).toHaveTextContent("Added to library: Akira (movie)"));
  expect(feedRows()[0]).toHaveTextContent("just now");
  expect(feedRows()).toHaveLength(2);
  expect(screen.queryByText(/Elsewhere/)).not.toBeInTheDocument();
  expect(screen.queryByText(/Hidden/)).not.toBeInTheDocument();

  // The same event twice is shown once: a later match lands on top of a single Akira row.
  act(() =>
    live({
      id: "00000000-0000-4000-8000-0000000000b3",
      type: "media_item.added",
      metadata: { title: "Akira", media_type: "movie" },
    }),
  );
  act(() =>
    live({
      id: "00000000-0000-4000-8000-0000000000b4",
      type: "media_item.removed",
      metadata: { title: "Dune" },
    }),
  );
  await waitFor(() => expect(feedRows()[0]).toHaveTextContent("Removed from library: Dune"));
  expect(feedRows()).toHaveLength(3);
  expect(screen.getAllByText("Added to library: Akira (movie)")).toHaveLength(1);
});

test("live_events_do_not_match_yesterday", async () => {
  vi.stubGlobal("EventSource", FakeEventSource);
  stubApi(base({ "GET /api/v1/system/activity": page([]) }));
  renderApp("/activity?date=yesterday");
  await screen.findByText("No events found");
  const emit = (over: Record<string, unknown>) =>
    act(() =>
      FakeEventSource.last!.emit("activity.created", { payload: { event: activity(over) } }),
    );
  // Recorded now: not yesterday.
  emit({ inserted_at: new Date().toISOString(), metadata: { title: "Today" } });
  // Recorded a day ago: yesterday, so it shows; by then the first one has been handled.
  emit({
    id: "00000000-0000-4000-8000-0000000000b5",
    inserted_at: new Date(Date.now() - 86_400_000).toISOString(),
    metadata: { title: "Yesterday's" },
  });
  await screen.findByText("Updated: Yesterday's");
  expect(feedRows()).toHaveLength(1);
  expect(screen.queryByText("Updated: Today")).not.toBeInTheDocument();
});

test("search_and_job_events_expand_their_details", async () => {
  stubApi(
    base({
      "GET /api/v1/system/activity": page([
        activity({
          id: "00000000-0000-4000-8000-0000000000b1",
          type: "search.completed",
          category: "search",
          metadata: {
            title: "Harbour Lights",
            query: "Harbour Lights 2031",
            results_count: 2,
            indexers_searched: 3,
            score: 91.5,
            breakdown: { quality: 60.25, language_matches: ["en", "ja"] },
            selected_release: "Harbour.Lights.2031.1080p",
            all_results: {
              results: [
                {
                  title: "Harbour.Lights.2031.1080p",
                  score: 91.5,
                  seeders: 12,
                  audio_languages: ["en"],
                  audio_assumed: true,
                },
                {
                  title: "Harbour.Lights.2030.720p",
                  score: 0,
                  seeders: 1,
                  status: "rejected",
                  rejection_reason: "year_mismatch: 2030",
                },
              ],
            },
          },
        }),
        activity({
          id: "00000000-0000-4000-8000-0000000000b2",
          type: "job.failed",
          category: "system",
          severity: "error",
          metadata: { job_name: "Scan", queue: "media", attempt: 2, max_attempts: 3 },
        }),
      ]),
    }),
  );
  renderApp("/activity");
  const search = (await screen.findByText("View search details")).closest("details")!;
  expect(within(search).getByText("Harbour Lights 2031")).toBeInTheDocument();
  expect(within(search).getByText("Quality: 60.3")).toBeInTheDocument();
  expect(within(search).getByText("Language matches: en+ja")).toBeInTheDocument();
  expect(within(search).getByText("Wrong year")).toBeInTheDocument();
  expect(within(search).getByText("EN (assumed)")).toBeInTheDocument();
  const job = screen.getByText("View error details").closest("details")!;
  expect(within(job).getByText("2/3")).toBeInTheDocument();
});
