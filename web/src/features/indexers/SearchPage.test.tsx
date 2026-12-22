import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";
import { FakeEventSource } from "../../test/events";

afterEach(() => vi.unstubAllGlobals());

const GB = 1024 * 1024 * 1024;
const SEARCH = "POST /api/v1/indexers/search/manual";
const MATCH = "POST /api/v1/metadata/release-match";
const GRAB = "POST /api/v1/indexers/grab";
const ADD_MOVIE = "POST /api/v1/library/add/movie";
const ADD_SHOW = "POST /api/v1/library/add/tv-show";
const MOVIES = "00000000-0000-4000-8000-00000000aaa1";
const SHOWS = "00000000-0000-4000-8000-00000000aaa2";
const ITEM = "00000000-0000-4000-8000-00000000bbb1";
const DOWNLOAD = "00000000-0000-4000-8000-00000000ccc1";

function result(over: Record<string, unknown> = {}) {
  return {
    title: "Quiet.Harbor.2031.1080p.BluRay.x264",
    size: 2 * GB,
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
    download_protocol: "torrent",
    ...over,
    quality: {
      resolution: "1080p",
      source: "BluRay",
      codec: "x264",
      audio: "DTS",
      hdr_format: null,
      dolby_vision: false,
      proper: false,
      repack: false,
      ...(over.quality as object | undefined),
    },
  };
}

const HARBOR = result();
const RETURNS = result({
  title: "Harbor.Returns.S01.720p.WEB-DL.x264",
  size: GB,
  seeders: 5,
  leechers: 1,
  download_url: "https://example.com/dl/2",
  info_url: null,
  indexer: "Indexer Two",
  sources: [],
  category: 5040,
  published_at: "2026-01-05T00:00:00Z",
  quality: { resolution: "720p", source: "WEB-DL" },
  download_protocol: "nzb",
});
const REMUX = result({
  title: "Quiet.Harbor.2031.2160p.BluRay.REMUX.x265",
  size: 4 * GB,
  seeders: 90,
  leechers: 900,
  download_url: "https://example.com/dl/3",
  info_url: null,
  sources: [],
  published_at: "2026-01-03T00:00:00Z",
  quality: { resolution: "2160p", source: "REMUX", codec: "x265" },
});

const indexer = (id: string, name: string, over: Record<string, unknown> = {}) => ({
  indexer: name,
  indexer_id: id,
  status: "ok",
  result_count: 1,
  error: null,
  error_type: null,
  duration_ms: 40,
  paused: [],
  completed: 1,
  total: 1,
  results: [],
  ...over,
});

/** The type the server gives a row: its category's, else what its title says. */
function releaseType({ category, title }: ReturnType<typeof result>) {
  if (category) {
    return { kind: category < 5000 ? "movies" : "series", source: "category" };
  }
  return /\.\d{4}\./.test(title)
    ? { kind: "movies", source: "title" }
    : { kind: "unknown", source: "none" };
}

/** One search's stream: its start, each indexer's results so far and the list. */
function answer(
  results: ReturnType<typeof result>[],
  indexers = [indexer("idx-1", "Indexer One")],
) {
  const rows = results.map((entry, position) => ({
    result: entry,
    release_type: releaseType(entry),
    score: 50,
    breakdown: {},
    limit_violation: null,
    prior_attempt: null,
    limit_reason: null,
    stream_position: position,
  }));
  const context = { existing_files: null, blocking_downloads: [] };
  const events = [
    {
      type: "start",
      query: "Harbor",
      total: indexers.length,
      profile: true,
      cardigann: null,
      file_choice: false,
      indexers: indexers.map((row) => ({ ...row, status: "pending" })),
      ...context,
    },
    ...indexers.map((row) => ({ type: "indexer_result", indexer: { ...row, results: rows } })),
    {
      type: "done",
      response: {
        query: "Harbor",
        results: rows,
        indexer_errors: [],
        indexers_searched: indexers.length,
        ...context,
      },
    },
  ];
  return { rawBody: `${events.map((event) => JSON.stringify(event)).join("\n")}\n` };
}

type Routes = Parameters<typeof stubApi>[0];

function routes(extra: Routes = {}): Routes {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("user") },
    "GET /api/v1/indexers/searchable": {
      body: [
        { id: "idx-1", name: "Indexer One", type: "prowlarr" },
        { id: "def-1", name: "Amber Tracker", type: "cardigann" },
      ],
    },
    "GET /api/v1/indexers/categories": {
      body: [{ id: 2040, name: "Movies/HD", kind: "movies" }],
    },
    "GET /api/v1/settings/library-paths/options": {
      body: [
        { id: MOVIES, label: "Films", type: "movies" },
        { id: SHOWS, label: "Shows", type: "series" },
      ],
    },
    "GET /api/v1/quality/profiles": { body: [{ id: "q-1", name: "HD", is_default: true }] },
    [SEARCH]: answer([]),
    ...extra,
  };
}

const bodies = (calls: Call[], key: string) =>
  calls.filter((call) => `${call.method} ${call.path}` === key).map((call) => call.body);
const rows = () => within(screen.getByRole("table")).getAllByRole("row").slice(1);
const rowOf = (release: { title: string }) => screen.getByText(release.title).closest("tr")!;

test("search_runs_from_url_renders_results_filters_and_sorts", async () => {
  const calls = stubApi(routes({ [SEARCH]: answer([HARBOR, RETURNS, REMUX]) }));
  renderApp("/search?q=Harbor");
  expect(
    await screen.findByRole("heading", { level: 1, name: "Search Media" }),
  ).toBeInTheDocument();
  expect(await screen.findByText('3 results for "Harbor"')).toBeInTheDocument();

  // Default sort is quality: the 2160p REMUX first.
  expect(rows()).toHaveLength(3);
  const [first] = rows();
  for (const text of [REMUX.title, "2160p", "REMUX", "x265", "4.0 GB", "99%"]) {
    expect(within(first!).getByText(text)).toBeInTheDocument();
  }
  const harbor = within(rowOf(HARBOR));
  for (const text of ["1080p", "BluRay", "DTS", "2.0 GB", "100%"]) {
    expect(harbor.getByText(text)).toBeInTheDocument();
  }
  // A release several indexers listed names them all.
  expect(harbor.getByText("2 sources")).toHaveAttribute("title", "Indexer One, Indexer Two");
  expect(within(rowOf(RETURNS)).getAllByText("Usenet").length).toBeGreaterThan(0);
  expect(bodies(calls, SEARCH)).toEqual([{ query: "Harbor", min_seeders: 0 }]);

  const sort = (value: string) =>
    fireEvent.change(screen.getByLabelText("Sort"), { target: { value } });
  for (const [value, title] of [
    ["seeders", HARBOR.title],
    ["date", RETURNS.title],
    ["size", REMUX.title],
  ] as const) {
    sort(value);
    expect(within(rows()[0]!).getByText(title)).toBeInTheDocument();
  }

  const filter = (label: string, value: string) =>
    fireEvent.change(screen.getByLabelText(label), { target: { value } });
  filter("Quality", "1080p");
  expect(rows()).toEqual([rowOf(HARBOR)]);
  filter("Quality", "");
  filter("Library type", "series");
  expect(rows()).toEqual([rowOf(RETURNS)]);
  filter("Library type", "all");
  filter("Min seeders", "50");
  expect(rows()).toHaveLength(2);
  // Filters narrow what was found; the indexers are not asked again.
  expect(bodies(calls, SEARCH)).toHaveLength(1);

  fireEvent.click(screen.getByRole("button", { name: HARBOR.title }));
  const dialog = within(screen.getByRole("dialog", { name: HARBOR.title }));
  for (const text of ["1080p BluRay x264 DTS", "2.0 GB", "Indexer One, Indexer Two", "2040"]) {
    expect(dialog.getByText(text)).toBeInTheDocument();
  }
  expect(dialog.getByText("Downloads to:")).toBeInTheDocument();
  fireEvent.click(dialog.getByRole("button", { name: "Cancel" }));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

test("search_reports_each_indexer_and_retries_one", async () => {
  const failed = indexer("def-1", "Amber Tracker", {
    status: "error",
    error: "Connection refused",
    result_count: 0,
  });
  const calls = stubApi(
    routes({
      [SEARCH]: [
        answer([HARBOR], [indexer("idx-1", "Indexer One"), failed]),
        answer([HARBOR, REMUX], [indexer("def-1", "Amber Tracker")]),
      ],
    }),
  );
  renderApp("/search?q=Harbor");
  expect(await screen.findByText("Connection refused")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Retry" }));
  expect(await screen.findByText('2 results for "Harbor"')).toBeInTheDocument();
  expect(bodies(calls, SEARCH)[1]).toMatchObject({
    query: "Harbor",
    indexer_ids: ["def-1"],
    known_results: [{ title: HARBOR.title }],
  });
  expect(screen.queryByText("Connection refused")).not.toBeInTheDocument();
});

test("search_shows_no_results", async () => {
  stubApi(routes());
  renderApp("/search?q=Nothing");
  expect(await screen.findByText("No Results Found")).toBeInTheDocument();
  expect(screen.getByText('No releases found for "Nothing"')).toBeInTheDocument();
});

test("search_reports_request_errors", async () => {
  stubApi(
    routes({ [SEARCH]: { status: 500, body: { error: { code: "internal", message: "boom" } } } }),
  );
  renderApp("/search?q=Harbor");
  expect(await screen.findByText(/^Search failed: /)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
  expect(screen.queryByText("No Results Found")).not.toBeInTheDocument();
});

test("search_form_navigates_and_indexer_selection_scopes_requests", async () => {
  const calls = stubApi(routes());
  const { router } = renderApp("/search");
  expect(await screen.findByText("Search for Media")).toBeInTheDocument();
  const input = await screen.findByPlaceholderText(
    "Search for movies, TV shows, or specific releases...",
  );
  const submit = () => fireEvent.click(screen.getByRole("button", { name: "Search" }));
  fireEvent.change(input, { target: { value: "  Harbor  " } });
  submit();
  await waitFor(() => expect(router.state.location.search).toEqual({ q: "Harbor" }));
  await waitFor(() => expect(bodies(calls, SEARCH)).toEqual([{ query: "Harbor", min_seeders: 0 }]));
  await screen.findByText("No Results Found");

  // Unselecting one indexer sends the remaining id list with the next search.
  fireEvent.click(screen.getByText("Indexers").closest("summary")!);
  fireEvent.click(screen.getByRole("checkbox", { name: /Amber Tracker/ }));
  submit();
  await waitFor(() =>
    expect(bodies(calls, SEARCH).slice(1)).toEqual([
      { query: "Harbor", min_seeders: 0, indexer_ids: ["idx-1"] },
    ]),
  );

  fireEvent.click(screen.getByRole("button", { name: "None" }));
  expect(await screen.findByText("Select at least one indexer")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Search" })).toBeDisabled();
});

test("search_handles_no_configured_indexers", async () => {
  stubApi(routes({ "GET /api/v1/indexers/searchable": { body: [] } }));
  renderApp("/search");
  expect(await screen.findByText(/No indexers configured\./)).toBeInTheDocument();
  expect(screen.getByRole("link", { name: "Configure indexers" })).toHaveAttribute(
    "href",
    "/admin/indexers",
  );
  expect(
    screen.queryByPlaceholderText("Search for movies, TV shows, or specific releases..."),
  ).not.toBeInTheDocument();
});

// Downloading a release.

const match = (id: string, over: Record<string, unknown> = {}) => ({
  provider_id: id,
  provider: "tmdb",
  media_type: "movie",
  title: "Quiet Harbor",
  release_date: "2031-03-01",
  poster_path: null,
  overview: `Overview ${id}`,
  genre_ids: [],
  origin_country: [],
  ...over,
});
const matched = (outcome: string, matches: ReturnType<typeof match>[] = []) => ({
  body: { outcome, matches, search_hint: "Quiet Harbor" },
});
const added = {
  status: 201,
  body: {
    created: true,
    media_item: { id: ITEM, title: "Quiet Harbor", type: "movie", monitored: true },
    user_errors: [],
  },
};
const grabbed = { status: 201, body: { download: { id: DOWNLOAD }, target: {} } };

/** Opens the download dialog of `release` from its row. */
async function openDownload(release: ReturnType<typeof result>, extra: Routes) {
  vi.stubGlobal("EventSource", FakeEventSource);
  const calls = stubApi(routes({ [SEARCH]: answer([release]), ...extra }));
  renderApp("/search?q=Harbor");
  await screen.findByText(release.title);
  fireEvent.click(within(rowOf(release)).getByRole("button", { name: "Download to library" }));
  const dialog = await screen.findByRole("dialog", { name: "Download" });
  await within(dialog).findByRole("radio", { name: "Movies" });
  return { calls, dialog: within(dialog) };
}

const confirm = () =>
  fireEvent.click(
    within(screen.getByRole("dialog", { name: "Download" })).getByRole("button", {
      name: "Download",
    }),
  );
const emit = (topic: string, payload: unknown) =>
  act(() => FakeEventSource.last!.emit(topic, payload));

test("search_download_adds_the_matched_movie_and_grabs_the_release", async () => {
  const { calls, dialog } = await openDownload(HARBOR, {
    [MATCH]: matched("matched", [match("910")]),
    [ADD_MOVIE]: added,
    [GRAB]: grabbed,
  });
  expect(dialog.getByText("Movies/HD")).toBeInTheDocument();
  expect(dialog.getByRole("radio", { name: "Movies" })).toBeChecked();
  // The franchise is known only after the match, so the library starts open.
  expect(dialog.getByLabelText("Library")).toHaveDisplayValue("Automatic");
  expect(dialog.queryByLabelText("Search on Add")).not.toBeInTheDocument();
  await waitFor(() => expect(dialog.getByLabelText("Quality Profile")).toHaveDisplayValue("HD"));
  confirm();

  await waitFor(() => expect(bodies(calls, GRAB)).toHaveLength(1));
  expect(bodies(calls, MATCH)).toEqual([{ title: HARBOR.title, media_type: "movie" }]);
  expect(bodies(calls, ADD_MOVIE)).toEqual([
    { tmdb_id: 910, quality_profile_id: "q-1", monitored: true, search_now: false },
  ]);
  expect(bodies(calls, GRAB)).toEqual([{ result: HARBOR, media_item_id: ITEM }]);
  await waitFor(() =>
    expect(
      within(rowOf(HARBOR)).getByRole("button", { name: "Download to library" }),
    ).toBeEnabled(),
  );

  // The client's answer comes as an event; another page's grab is not ours.
  emit("download.grab_completed", { download_id: ITEM });
  expect(screen.queryByText(/added to library/)).not.toBeInTheDocument();
  emit("download.grab_completed", { download_id: DOWNLOAD });
  expect(
    await screen.findByText(
      "Quiet Harbor added to library and download started. View in Downloads queue.",
    ),
  ).toBeInTheDocument();
});

test("search_download_reports_a_failed_grab", async () => {
  const { calls } = await openDownload(HARBOR, {
    [MATCH]: matched("matched", [match("910")]),
    [ADD_MOVIE]: { ...added, status: 409, body: { ...added.body, created: false } },
    [GRAB]: grabbed,
  });
  fireEvent.change(screen.getByLabelText("Library"), { target: { value: MOVIES } });
  confirm();
  await waitFor(() => expect(bodies(calls, GRAB)).toHaveLength(1));
  // The movie was there already, so it keeps its own library.
  expect(bodies(calls, GRAB)[0]).not.toHaveProperty("library_path_id");
  await waitFor(() =>
    expect(
      within(rowOf(HARBOR)).getByRole("button", { name: "Download to library" }),
    ).toBeEnabled(),
  );
  emit("download.grab_failed", {
    download_id: DOWNLOAD,
    reason: "Download client not found: seedbox",
  });
  expect(
    await screen.findByText(
      "Quiet Harbor added to library, but download client 'seedbox' not found.",
    ),
  ).toBeInTheDocument();
});

test("search_download_asks_which_show_an_ambiguous_release_is", async () => {
  const shows = [
    match("41", { provider: "tvdb", media_type: "tv_show", title: "Harbor Returns" }),
    match("42", { provider: "tvdb", media_type: "tv_show", title: "Harbor Returns Again" }),
  ];
  const { calls, dialog } = await openDownload(RETURNS, {
    [MATCH]: matched("ambiguous", shows),
    [ADD_SHOW]: added,
    [GRAB]: grabbed,
  });
  expect(dialog.getByRole("radio", { name: "TV Series" })).toBeChecked();
  await waitFor(() => expect(dialog.getByLabelText(/^Library/)).toHaveDisplayValue("Shows"));
  fireEvent.change(dialog.getByLabelText("Season Monitoring"), { target: { value: "first" } });
  confirm();

  const picker = within(await screen.findByRole("dialog", { name: "Multiple Matches Found" }));
  fireEvent.click(picker.getByRole("button", { name: /Harbor Returns Again/ }));
  await waitFor(() => expect(bodies(calls, GRAB)).toHaveLength(1));
  expect(bodies(calls, ADD_SHOW)).toEqual([
    {
      tvdb_id: 42,
      library_path_id: SHOWS,
      quality_profile_id: "q-1",
      monitored: true,
      season_monitoring: "first",
      search_now: false,
      // The import may start before a background job has fetched the episodes.
      episodes_inline: true,
    },
  ]);
  expect(bodies(calls, GRAB)[0]).toMatchObject({ media_item_id: ITEM, library_path_id: SHOWS });
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
});

test("search_download_searches_by_hand_when_nothing_matches", async () => {
  const { calls } = await openDownload(HARBOR, {
    [MATCH]: matched("no_match"),
    "GET /api/v1/metadata/discover": {
      body: { category: "search", media_type: "movie", results: [match("911")], page: 1 },
    },
    [ADD_MOVIE]: [
      {
        status: 503,
        body: {
          created: false,
          media_item: null,
          user_errors: [{ code: "METADATA_UNAVAILABLE", message: "relay down", field: [] }],
        },
      },
      added,
    ],
    [GRAB]: grabbed,
  });
  confirm();
  const dialog = within(await screen.findByRole("dialog", { name: "Manual Search Required" }));
  expect(screen.getByText("Could not find matching media automatically")).toBeInTheDocument();
  const query = dialog.getByPlaceholderText("Enter media title to search...");
  expect(query).toHaveValue("Quiet Harbor");
  fireEvent.change(query, { target: { value: "Harbor" } });
  fireEvent.click(dialog.getByRole("button", { name: "Search" }));

  // A failed pick keeps the dialog, so another can be made.
  const pick = async () =>
    fireEvent.click(await dialog.findByRole("button", { name: /Quiet Harbor/ }));
  await pick();
  expect(
    await screen.findByText("Metadata provider error: Failed to fetch details"),
  ).toBeInTheDocument();
  await waitFor(() => expect(dialog.getByRole("button", { name: /Quiet Harbor/ })).toBeEnabled());
  await pick();
  await waitFor(() => expect(bodies(calls, GRAB)).toHaveLength(1));
  expect(calls.some((call) => call.path === "/api/v1/metadata/discover?type=movie&q=Harbor")).toBe(
    true,
  );
});

test("search_download_retries_after_a_metadata_error", async () => {
  const { calls } = await openDownload(HARBOR, {
    [MATCH]: [{ status: 503, body: {} }, matched("matched", [match("910")])],
    [ADD_MOVIE]: added,
    [GRAB]: grabbed,
  });
  confirm();
  const dialog = within(await screen.findByRole("dialog", { name: "Metadata Provider Error" }));
  expect(dialog.getByText("Metadata provider error: Search failed")).toBeInTheDocument();
  fireEvent.click(dialog.getByRole("button", { name: "Retry" }));
  await waitFor(() => expect(bodies(calls, GRAB)).toHaveLength(1));
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

test("search_download_leaves_an_undetected_type_to_the_user", async () => {
  const { dialog } = await openDownload(
    result({ title: "harbor", category: null, sources: [] }),
    {},
  );
  expect(dialog.getByText("Choose a type to continue.")).toBeInTheDocument();
  expect(dialog.getByRole("button", { name: "Download" })).toBeDisabled();
  fireEvent.click(dialog.getByRole("radio", { name: "TV Series" }));
  expect(await dialog.findByLabelText("Season Monitoring")).toBeInTheDocument();
  expect(dialog.getByRole("button", { name: "Download" })).toBeEnabled();
});

test("search_sends_guests_to_the_request_system", async () => {
  stubApi(
    routes({
      "GET /api/v1/accounts/me": { body: user("guest") },
      [SEARCH]: answer([HARBOR]),
    }),
  );
  renderApp("/search?q=Harbor");
  await screen.findByText(HARBOR.title);
  expect(screen.getByRole("button", { name: "Please use the request system" })).toBeDisabled();
  fireEvent.click(screen.getByRole("button", { name: HARBOR.title }));
  expect(
    screen.getByText("Please use the request system to add media to the library"),
  ).toBeInTheDocument();
});
