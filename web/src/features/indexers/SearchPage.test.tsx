import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

function indexerItem(over: Record<string, unknown> = {}) {
  return {
    id: "idx-1",
    name: "Indexer One",
    type: "prowlarr",
    enabled: true,
    priority: 1,
    base_url: "http://prowlarr:9696",
    rate_limit: null,
    health: { status: "healthy", checked_at: null, details: {}, error: null },
    rate_limit_stats: { requests_last_minute: 0, window_start: 0, current_time: 0 },
    consecutive_failures: 0,
    ...over,
  };
}

function quality(over: Record<string, unknown> = {}) {
  return {
    resolution: "1080p",
    source: "BluRay",
    codec: "x264",
    audio: "DTS",
    hdr_format: null,
    dolby_vision: false,
    proper: false,
    repack: false,
    ...over,
  };
}

function result(over: Record<string, unknown> = {}) {
  return {
    title: "Matrix.1999.1080p.BluRay.x264",
    size: 2 * 1024 * 1024 * 1024,
    seeders: 200,
    leechers: 10,
    download_url: "https://example.com/dl/1",
    info_url: "https://example.com/release/1",
    indexer: "Indexer One",
    sources: [
      { indexer: "Indexer One", info_url: "https://example.com/release/1" },
      { indexer: "Indexer Two", info_url: null },
    ],
    category: 2040,
    published_at: "2026-01-02T00:00:00Z",
    quality: quality(),
    download_protocol: "torrent",
    ...over,
  };
}

const RESULTS = [
  result(),
  result({
    title: "Matrix.Reloaded.1999.720p.WEB-DL.x264",
    size: 1024 * 1024 * 1024,
    seeders: 5,
    leechers: 1,
    download_url: "https://example.com/dl/2",
    info_url: null,
    indexer: "Indexer Two",
    sources: [],
    category: 5040,
    published_at: "2026-01-05T00:00:00Z",
    quality: quality({ resolution: "720p", source: "WEB-DL" }),
    download_protocol: "nzb",
  }),
  result({
    title: "Matrix.1999.2160p.BluRay.REMUX.x265",
    size: 4 * 1024 * 1024 * 1024,
    seeders: 90,
    leechers: 900,
    download_url: "https://example.com/dl/3",
    info_url: null,
    indexer: "Indexer One",
    sources: [],
    category: 2040,
    published_at: "2026-01-03T00:00:00Z",
    quality: quality({ resolution: "2160p", source: "REMUX", codec: "x265" }),
    download_protocol: "torrent",
  }),
];

function baseRoutes(extra: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    "GET /api/v1/indexers/": {
      body: {
        data: [
          indexerItem(),
          indexerItem({ id: "idx-2", name: "Indexer Two", type: "newznab" }),
          indexerItem({ id: "idx-3", name: "Disabled Indexer", enabled: false }),
        ],
      },
    },
    "GET /api/v1/indexers/search": {
      body: { results: [], indexer_errors: [], indexers_searched: 2 },
    },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

function searchCalls(calls: Call[]) {
  return calls.filter(
    (call) => call.method === "GET" && call.path.startsWith("/api/v1/indexers/search"),
  );
}

function queryOf(call: Call): URLSearchParams {
  return new URLSearchParams(call.path.split("?")[1] ?? "");
}

test("search_runs_from_url_renders_results_filters_sorts_and_payloads", async () => {
  const calls = stubApi(
    baseRoutes({
      "GET /api/v1/indexers/search": {
        body: { results: RESULTS, indexer_errors: [], indexers_searched: 2 },
      },
    }),
  );
  renderApp("/search?q=Matrix");
  expect(
    await screen.findByRole("heading", { level: 1, name: "Search Media" }),
  ).toBeInTheDocument();
  expect(await screen.findByText('3 results for "Matrix"')).toBeInTheDocument();

  const rows = () => within(screen.getByRole("table")).getAllByRole("row").slice(1);
  expect(rows()).toHaveLength(3);
  // Default sort is quality: 2160p REMUX first.
  expect(within(rows()[0]!).getByText("Matrix.1999.2160p.BluRay.REMUX.x265")).toBeInTheDocument();
  expect(within(rows()[0]!).getByText("2160p")).toBeInTheDocument();
  expect(within(rows()[0]!).getByText("REMUX")).toBeInTheDocument();
  expect(within(rows()[0]!).getByText("x265")).toBeInTheDocument();
  expect(within(rows()[0]!).getByText("4.0 GB")).toBeInTheDocument();
  expect(within(rows()[0]!).getByText("2040")).toBeInTheDocument();
  expect(within(rows()[0]!).getByText("99%")).toBeInTheDocument();

  const firstResultRow = screen.getByText("Matrix.1999.1080p.BluRay.x264").closest("tr")!;
  expect(within(firstResultRow).getByText("1080p")).toBeInTheDocument();
  expect(within(firstResultRow).getByText("BluRay")).toBeInTheDocument();
  expect(within(firstResultRow).getByText("DTS")).toBeInTheDocument();
  expect(within(firstResultRow).getByText("2.0 GB")).toBeInTheDocument();
  expect(within(firstResultRow).getByText("100%")).toBeInTheDocument();
  expect(within(firstResultRow).getByText("↑ 200")).toBeInTheDocument();
  expect(within(firstResultRow).getByText("↓ 10")).toBeInTheDocument();
  // Deduplicated release lists every source.
  const sourcesBadge = within(firstResultRow).getByText("2 sources");
  expect(sourcesBadge).toHaveAttribute("title", "Indexer One, Indexer Two");

  const nzbRow = screen.getByText("Matrix.Reloaded.1999.720p.WEB-DL.x264").closest("tr")!;
  expect(within(nzbRow).getByText("Usenet")).toBeInTheDocument();

  const callsAfterLoad = searchCalls(calls);
  expect(callsAfterLoad).toHaveLength(1);
  const query = queryOf(callsAfterLoad[0]!);
  expect(query.get("q")).toBe("Matrix");
  expect(query.get("deduplicate")).toBe("true");
  expect(query.get("max_results")).toBe("100");
  expect(query.has("indexer_ids")).toBe(false);
  expect(query.has("min_seeders")).toBe(false);

  // Sorting by seeders puts the 1080p release (200 seeders) first.
  fireEvent.change(screen.getByLabelText("Sort"), { target: { value: "seeders" } });
  expect(within(rows()[0]!).getByText("Matrix.1999.1080p.BluRay.x264")).toBeInTheDocument();
  // Sorting by date puts the newest release (Jan 5) first.
  fireEvent.change(screen.getByLabelText("Sort"), { target: { value: "date" } });
  expect(within(rows()[0]!).getByText("Matrix.Reloaded.1999.720p.WEB-DL.x264")).toBeInTheDocument();
  // Sorting by size puts the largest release first.
  fireEvent.change(screen.getByLabelText("Sort"), { target: { value: "size" } });
  expect(within(rows()[0]!).getByText("Matrix.1999.2160p.BluRay.REMUX.x265")).toBeInTheDocument();

  // Quality filter narrows to 1080p.
  fireEvent.change(screen.getByLabelText("Quality"), { target: { value: "1080p" } });
  expect(await screen.findByText('1 result for "Matrix"')).toBeInTheDocument();
  expect(rows()).toHaveLength(1);
  expect(within(rows()[0]!).getByText("Matrix.1999.1080p.BluRay.x264")).toBeInTheDocument();

  // Library type filter uses the category (5040 is TV, 2040 is movies).
  fireEvent.change(screen.getByLabelText("Quality"), { target: { value: "" } });
  fireEvent.change(screen.getByLabelText("Library type"), { target: { value: "series" } });
  expect(await screen.findByText('1 result for "Matrix"')).toBeInTheDocument();
  const seriesRow = rows()[0]!;
  expect(within(seriesRow).getByText("Matrix.Reloaded.1999.720p.WEB-DL.x264")).toBeInTheDocument();
  expect(within(seriesRow).getByText("TV Series")).toBeInTheDocument();

  // Min seeders is sent to the server and filters client-side too.
  fireEvent.change(screen.getByLabelText("Library type"), { target: { value: "all" } });
  fireEvent.change(screen.getByLabelText("Min seeders"), { target: { value: "50" } });
  await waitFor(() => {
    expect(searchCalls(calls).length).toBeGreaterThanOrEqual(2);
  });
  await waitFor(() => {
    const latest = searchCalls(calls).at(-1)!;
    expect(queryOf(latest).get("min_seeders")).toBe("50");
  });
  const filteredRows = rows();
  expect(
    filteredRows.some((row) => within(row).queryByText("Matrix.Reloaded.1999.720p.WEB-DL.x264")),
  ).toBe(false);

  // Detail modal shows full release metadata.
  fireEvent.click(screen.getByRole("button", { name: "Matrix.1999.1080p.BluRay.x264" }));
  const dialog = screen.getByRole("dialog", { name: "Matrix.1999.1080p.BluRay.x264" });
  expect(within(dialog).getByText("1080p BluRay x264 DTS")).toBeInTheDocument();
  expect(within(dialog).getByText("2.0 GB")).toBeInTheDocument();
  expect(within(dialog).getByText("Indexer One, Indexer Two")).toBeInTheDocument();
  expect(within(dialog).getAllByText("2040").length).toBeGreaterThan(0);
  fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

test("search_shows_no_results_and_indexer_errors", async () => {
  stubApi(
    baseRoutes({
      "GET /api/v1/indexers/search": {
        body: {
          results: [],
          indexer_errors: [{ indexer: "Indexer One", error: "Timed out", error_type: "timeout" }],
          indexers_searched: 2,
        },
      },
    }),
  );
  renderApp("/search?q=Nothing");
  expect(await screen.findByText("No Results Found")).toBeInTheDocument();
  expect(screen.getByText('No releases found for "Nothing"')).toBeInTheDocument();
  expect(screen.getByText(/Indexer One: Timed out/)).toBeInTheDocument();
  expect(screen.getByText("timeout")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
});

test("search_reports_request_errors", async () => {
  stubApi(
    baseRoutes({
      "GET /api/v1/indexers/search": {
        status: 500,
        body: { error: { code: "internal", message: "boom" } },
      },
    }),
  );
  renderApp("/search?q=Matrix");
  expect(await screen.findByText("Search failed: boom")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
  expect(screen.queryByText("No Results Found")).not.toBeInTheDocument();
});

test("search_form_navigates_and_indexer_selection_scopes_requests", async () => {
  const calls = stubApi(baseRoutes());
  const { router } = renderApp("/search");
  expect(await screen.findByText("Search for Media")).toBeInTheDocument();

  const input = await screen.findByPlaceholderText(
    "Search for movies, TV shows, or specific releases...",
  );
  fireEvent.change(input, { target: { value: "  Dune  " } });
  fireEvent.click(screen.getByRole("button", { name: "Search" }));
  await waitFor(() => expect(router.state.location.search).toEqual({ q: "Dune" }));
  await waitFor(() => expect(searchCalls(calls)).toHaveLength(1));
  expect(queryOf(searchCalls(calls)[0]!).get("q")).toBe("Dune");

  // Unselecting one indexer sends the remaining id list.
  fireEvent.click(screen.getByText("Indexers").closest("summary")!);
  fireEvent.click(screen.getByRole("checkbox", { name: /Indexer Two/ }));
  await waitFor(() => {
    const latest = searchCalls(calls).at(-1)!;
    expect(queryOf(latest).get("indexer_ids")).toBe("idx-1");
  });

  // Selecting none disables search and shows the warning.
  fireEvent.click(screen.getByRole("button", { name: "None" }));
  expect(await screen.findByText("Select at least one indexer")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Search" })).toBeDisabled();

  // Selecting all clears indexer_ids (searches every enabled indexer).
  fireEvent.click(screen.getByRole("button", { name: "All" }));
  await waitFor(() => {
    const latest = searchCalls(calls).at(-1)!;
    expect(queryOf(latest).has("indexer_ids")).toBe(false);
  });
});

test("search_handles_no_configured_indexers", async () => {
  stubApi(
    baseRoutes({
      "GET /api/v1/indexers/": { body: { data: [] } },
    }),
  );
  renderApp("/search");
  expect(await screen.findByText(/No indexers configured\./)).toBeInTheDocument();
  const configure = screen.getByRole("link", { name: "Configure indexers" });
  expect(configure).toHaveAttribute("href", "/admin/indexers");
  expect(
    screen.queryByPlaceholderText("Search for movies, TV shows, or specific releases..."),
  ).not.toBeInTheDocument();
});
