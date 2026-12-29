import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../../test/app";
import { FakeEventSource } from "../../../test/events";
import { formatSeeders } from "./Results";

afterEach(() => {
  vi.unstubAllGlobals();
});

const MOVIE = "00000000-0000-4000-8000-00000000e001";
const GB = 1024 ** 3;

const movie = {
  id: MOVIE,
  type: "movie",
  title: "Harbor Lights",
  year: 2031,
  category: "movie",
  category_override: false,
  monitored: true,
  genres: [],
  cast: [],
  crew: [],
  videos: [],
  files: [],
  seasons: [],
  availability: { state: "missing", monitored: true },
  target_library: { name: "Movies", reason: "type_default" },
  default_download_audio_language: "original",
  metadata_source: "tmdb",
  metadata_source_pinned: false,
  inserted_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
};

type RowOptions = {
  resolution?: string;
  source?: string;
  codec?: string;
  size?: number;
  seeders?: number | null;
  indexer?: string;
  score?: number;
  result?: Record<string, unknown>;
  breakdown?: Record<string, unknown>;
  row?: Record<string, unknown>;
};

/** One ranked release; `name` is its title and its download URL. */
function release(name: string, position: number, o: RowOptions = {}) {
  const score = o.score ?? 82.4;
  return {
    result: {
      title: name,
      size: o.size ?? 4 * GB,
      seeders: o.seeders === undefined ? 120 : o.seeders,
      leechers: 1,
      download_url: `https://tracker.test/get/${name}`,
      info_url: `https://tracker.test/view/${name}`,
      indexer: o.indexer ?? "Amber Tracker",
      sources: [],
      terms: null,
      quality: {
        resolution: o.resolution ?? "1080p",
        source: o.source ?? "BluRay",
        codec: o.codec ?? "x265",
        audio: null,
        hdr_format: null,
        dolby_vision: false,
        proper: false,
        repack: false,
      },
      download_protocol: "torrent",
      published_at: "2026-01-01T00:00:00Z",
      ...o.result,
    },
    score,
    breakdown: {
      age: 0,
      audio_assumed: false,
      audio_languages: ["en"],
      custom_format_score: 0,
      freeleech: 0,
      identity_penalty: 0,
      language_matches: 1,
      language_rank: 0,
      limit_violation: null,
      quality: 90,
      seeder_penalty: 0,
      seeders: 60,
      size: 20,
      tag_bonus: 0,
      title_match: 100,
      total: score,
      ...o.breakdown,
    },
    limit_violation: null,
    prior_attempt: null,
    limit_reason: null,
    stream_position: position,
    ...o.row,
  };
}

type Release = ReturnType<typeof release>;

const indexer = (name: string, over: Record<string, unknown> = {}) => ({
  indexer: name,
  indexer_id: name.toLowerCase().replaceAll(" ", "-"),
  status: "ok",
  result_count: 1,
  error: null as string | null,
  error_type: null,
  duration_ms: 40,
  paused: [],
  completed: 1,
  total: 1,
  results: [],
  ...over,
});

/** The answer of one search: its start, each indexer's result and the final list. */
function searchAnswer(
  rows: Release[],
  indexers = [indexer("Amber Tracker")],
  start: Record<string, unknown> = {},
) {
  const context = { existing_files: null, blocking_downloads: [] };
  const events = [
    {
      type: "start",
      query: "Harbor Lights 2031",
      total: indexers.length,
      profile: true,
      cardigann: null,
      file_choice: false,
      indexers: indexers.map((row) => ({ ...row, status: "pending", paused: [] })),
      ...context,
      ...start,
    },
    ...indexers.map((row) => ({ type: "indexer_result", indexer: { ...row, results: rows } })),
    {
      type: "done",
      response: {
        query: "Harbor Lights 2031",
        results: rows,
        indexer_errors: [],
        indexers_searched: indexers.length,
        ...context,
      },
    },
  ];
  return { rawBody: `${events.map((event) => JSON.stringify(event)).join("\n")}\n` };
}

const SEARCH = "POST /api/v1/indexers/search/manual";

async function openDialog(extra: Parameters<typeof stubApi>[0]) {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 0 } },
    [`GET /api/v1/library/items/${MOVIE}`]: { body: movie },
    ...extra,
  });
  renderApp(`/movies/${MOVIE}`);
  await screen.findByRole("heading", { level: 1, name: "Harbor Lights" });
  fireEvent.click(document.getElementById("manual-search-button")!);
  const dialog = await screen.findByRole("dialog");
  return { calls, dialog };
}

/** The listed releases, top to bottom. */
const titles = () =>
  [...document.querySelectorAll("#manual-search-results > li")].map(
    (row) => row.querySelector(".list-col-grow > [title]")?.textContent,
  );

const searches = (calls: Call[]) =>
  calls.filter((call) => call.path === "/api/v1/indexers/search/manual");

const element = (id: string) => document.getElementById(id)!;

test("manual_search_lists_the_servers_ranking_and_sorts_on_request", async () => {
  // The top release has the lower score: its language outranks the other's.
  await openDialog({
    [SEARCH]: searchAnswer([
      release("Preferred", 0, { score: 60, size: 2 * GB, seeders: 15 }),
      release("Dubbed", 1, { score: 91, size: 9 * GB, seeders: 80 }),
    ]),
  });
  await waitFor(() => expect(titles()).toEqual(["Preferred", "Dubbed"]));

  const columns = within(element("manual-search-columns"));
  fireEvent.click(columns.getByRole("button", { name: "Size" }));
  expect(titles()).toEqual(["Dubbed", "Preferred"]);
  fireEvent.click(columns.getByRole("button", { name: "Score" }));
  expect(titles()).toEqual(["Preferred", "Dubbed"]);
  // Phones have the same choices in a menu.
  fireEvent.click(
    within(element("manual-search-sort")).getByRole("button", { name: "Most Seeds" }),
  );
  expect(titles()).toEqual(["Dubbed", "Preferred"]);
});

test("manual_search_filters_narrow_the_results_and_clear", async () => {
  const { dialog } = await openDialog({
    [SEARCH]: searchAnswer([
      release("Small", 0, { resolution: "720p", codec: "h264", seeders: 5 }),
      release("Medium", 1, { source: "WEB-DL", indexer: "Birch Tracker" }),
      release("Large", 2, { resolution: "4K", codec: "HEVC", seeders: null }),
    ]),
  });
  await waitFor(() => expect(titles()).toHaveLength(3));

  fireEvent.click(element("manual-search-filters-button"));
  expect(element("manual-search-filter-toggle")).toBeChecked();
  expect(element("manual-search-results-pane")).toHaveAttribute("inert");
  const sheet = within(element("manual-search-filter-sheet"));
  // Codec spellings fold into one family, and only what the results hold is offered.
  expect(sheet.getByRole("checkbox", { name: "HEVC" })).toBeInTheDocument();
  expect(sheet.queryByRole("checkbox", { name: "AV1" })).toBeNull();
  expect(sheet.getByRole("checkbox", { name: /^Amber Tracker ?2$/ })).toBeInTheDocument();

  fireEvent.click(sheet.getByRole("checkbox", { name: "4K" }));
  expect(titles()).toEqual(["Large"]);
  expect(element("manual-search-chip-quality")).toHaveTextContent("4K");
  fireEvent.click(sheet.getByRole("checkbox", { name: "1080p" }));
  expect(titles()).toEqual(["Medium", "Large"]);
  expect(sheet.getByRole("button", { name: "Show 2 results" })).toBeInTheDocument();
  // Usenet releases have no seeders and pass the minimum.
  fireEvent.click(sheet.getByRole("button", { name: "Reset" }));
  fireEvent.change(sheet.getByRole("slider"), { target: { value: "10" } });
  expect(titles()).toEqual(["Medium", "Large"]);
  fireEvent.click(sheet.getByRole("checkbox", { name: "AVC" }));
  expect(within(dialog).getByText("No releases match these filters")).toBeInTheDocument();

  fireEvent.click(sheet.getByRole("button", { name: "Show 0 results" }));
  expect(element("manual-search-filter-toggle")).not.toBeChecked();
  expect(element("manual-search-filters-button")).toHaveFocus();
  fireEvent.click(element("manual-search-empty-clear"));
  expect(titles()).toEqual(["Small", "Medium", "Large"]);
  expect(element("manual-search-chip-bar").querySelector(".badge")).toBeNull();
});

test("manual_search_row_names_language_ratio_terms_and_every_tracker", async () => {
  await openDialog({
    [SEARCH]: searchAnswer([
      release("Merged", 0, {
        result: {
          sources: [
            { indexer: "Amber Tracker", info_url: "https://amber.test/view/1" },
            { indexer: "Birch Tracker", info_url: null },
          ],
          terms: { download_volume_factor: 0, upload_volume_factor: 2, private: true },
        },
        breakdown: { audio_languages: ["en", "fr"], audio_assumed: true },
      }),
      release("Blocked", 1, {
        row: { prior_attempt: { kind: "blacklisted", reason: "stalled", at: null } },
      }),
    ]),
  });
  await waitFor(() => expect(titles()).toHaveLength(2));
  const merged = within(element("manual-search-result-0"));
  expect(merged.getByText("EN+FR (assumed)")).toBeInTheDocument();
  expect(merged.getByText("FL")).toBeInTheDocument();
  expect(merged.getByText("2x up")).toBeInTheDocument();
  expect(merged.getByText("Private tracker")).toBeInTheDocument();
  expect(element("manual-search-indexer-0")).toHaveTextContent("Amber Tracker +1");
  const menu = element("manual-search-indexer-0-menu");
  expect(menu.querySelector("a")).toHaveAttribute("href", "https://amber.test/view/1");
  expect(menu).toHaveTextContent("Birch Tracker");

  expect(element("manual-download-1")).toHaveTextContent("Grab anyway");
});

test("manual_search_without_a_quality_profile_shows_seeders_in_place_of_the_score", async () => {
  await openDialog({
    [SEARCH]: searchAnswer([release("Plain", 0, { seeders: 12_345 })], undefined, {
      profile: false,
    }),
  });
  await waitFor(() => expect(titles()).toEqual(["Plain"]));
  expect(screen.queryByTitle("Show score breakdown")).toBeNull();
  expect(
    within(element("manual-search-columns")).getAllByRole("button", { name: "Seeds" }),
  ).toHaveLength(2);
  expect(element("manual-search-result-0")).toHaveTextContent("12.3k");
});

test("manual_search_retries_one_indexer_and_keeps_the_other_results", async () => {
  const kept = release("Kept", 0);
  const found = release("Found", 0, { indexer: "Birch Tracker" });
  const birch = indexer("Birch Tracker");
  const { calls, dialog } = await openDialog({
    [SEARCH]: [
      searchAnswer(
        [kept],
        [
          indexer("Amber Tracker"),
          { ...birch, status: "timeout", result_count: 0, error: "Timed out" },
        ],
        { cardigann: { engine: "prowlarr", enabled: 2, installed: 3, trackers: [] } },
      ),
      searchAnswer([found, { ...kept, stream_position: 1 }], [birch]),
    ],
  });
  await waitFor(() => expect(titles()).toEqual(["Kept"]));
  expect(within(dialog).getByText("Cardigann: Prowlarr-based · 2/3")).toBeInTheDocument();
  expect(within(dialog).getByText("1 failed")).toBeInTheDocument();

  fireEvent.click(within(dialog).getByRole("button", { name: "Retry" }));
  await waitFor(() => expect(titles()).toEqual(["Found", "Kept"]));
  expect(within(dialog).queryByText("1 failed")).toBeNull();
  expect(within(dialog).getByText("2 results · 2/2 indexers")).toBeInTheDocument();
  expect(searches(calls)[1]?.body).toMatchObject({
    query: "Harbor Lights 2031",
    media_item_id: MOVIE,
    indexer_ids: ["birch-tracker"],
    known_results: [{ title: "Kept" }],
  });
});

test("manual_search_failed_retry_leaves_the_indexer_retryable", async () => {
  const { dialog } = await openDialog({
    [SEARCH]: [
      searchAnswer(
        [release("Kept", 0)],
        [indexer("Birch Tracker", { status: "error", error: "Refused" })],
      ),
      { status: 500, body: { error: { code: "internal", message: "No answer" } } },
    ],
  });
  await waitFor(() => expect(titles()).toEqual(["Kept"]));
  fireEvent.click(within(dialog).getByRole("button", { name: "Retry" }));
  expect(await within(dialog).findByText("Retry failed: No answer")).toBeInTheDocument();
  expect(within(dialog).getByRole("button", { name: "Retry" })).toBeInTheDocument();
  expect(titles()).toEqual(["Kept"]);
});

test("manual_search_retests_what_prowlarr_paused_before_searching_again", async () => {
  const pause = (id: number, name: string, minutes: number) => ({
    id,
    name,
    disabled_till: new Date(Date.now() + minutes * 60_000 + 5_000).toISOString(),
  });
  const amber = pause(1, "Amber Tracker", 12);
  const { calls, dialog } = await openDialog({
    [SEARCH]: [
      // A pause that has run out is not reported.
      searchAnswer([], [indexer("Hub", { paused: [amber, pause(2, "Birch Tracker", -5)] })]),
      searchAnswer([release("Found", 0)], [indexer("Hub")]),
    ],
    "POST /api/v1/indexers/hub/retest-paused": {
      body: { outcomes: [{ indexer: amber, status: "ok", error: null }], paused: [] },
    },
  });
  expect(
    await within(dialog).findByText(
      "Skipped by Prowlarr (paused after failures): Amber Tracker (12m left)",
    ),
  ).toBeInTheDocument();
  expect(within(dialog).getByText("1 paused")).toBeInTheDocument();
  expect(await within(dialog).findByText("No Results Found")).toBeInTheDocument();

  fireEvent.click(within(dialog).getByRole("button", { name: "Retest & search again" }));
  expect(await screen.findByText("Amber Tracker recovered")).toBeInTheDocument();
  await waitFor(() => expect(titles()).toEqual(["Found"]));
  expect(within(dialog).queryByText("1 paused")).toBeNull();
  const order = calls.map((call) => call.path).filter((path) => path.includes("/indexers/"));
  expect(order).toEqual([
    "/api/v1/indexers/search/manual",
    "/api/v1/indexers/hub/retest-paused",
    "/api/v1/indexers/search/manual",
  ]);
});

const PREVIEW = "POST /api/v1/indexers/grab/files";
const GRAB = "POST /api/v1/indexers/grab";
const file = (index: number, path: string, size: number, included: boolean) => ({
  index,
  path,
  size,
  included,
  importable: path.endsWith(".mkv"),
});

test("choose_files_grabs_only_the_chosen_files", async () => {
  const { calls } = await openDialog({
    [SEARCH]: searchAnswer(
      [release("Pack", 0), release("Usenet", 1, { result: { download_protocol: "nzb" } })],
      undefined,
      { file_choice: true },
    ),
    [PREVIEW]: {
      body: {
        status: "ready",
        preview: {
          id: "preview-1",
          files: [
            file(0, "Pack/one.mkv", GB, false),
            file(1, "Pack/two.mkv", 2 * GB, true),
            file(2, "Pack/notes.txt", 1024, false),
          ],
        },
      },
    },
    [GRAB]: { body: { download: { id: "d1" } } },
  });
  await waitFor(() => expect(titles()).toHaveLength(2));
  expect(document.getElementById("choose-files-1")).toBeNull();
  element("choose-files-0").focus();
  fireEvent.click(element("choose-files-0"));

  expect(await screen.findByText("Mydia picked 1 of 3 file")).toBeInTheDocument();
  const box = within(element("file-choice-box"));
  const confirm = () => element("file-choice-confirm");
  expect(confirm()).toHaveTextContent("Download selected (2.0 GB)");
  expect(element("file-choice-tree").querySelector("progress")).toBeNull();

  fireEvent.click(box.getByRole("checkbox", { name: /two\.mkv/ }));
  fireEvent.click(box.getByRole("checkbox", { name: /notes\.txt/ }));
  expect(box.getByText("Choose at least one video file.")).toBeInTheDocument();
  expect(confirm()).toBeDisabled();
  fireEvent.click(box.getByRole("checkbox", { name: /one\.mkv/ }));
  fireEvent.click(confirm());

  await waitFor(() =>
    expect(calls.find((call) => call.path === "/api/v1/indexers/grab")?.body).toMatchObject({
      result: { title: "Pack" },
      media_item_id: MOVIE,
      file_choice: { preview_id: "preview-1", indexes: [0, 2] },
    }),
  );
  expect(document.getElementById("file-choice-modal")).toBeNull();
});

test("choose_files_offers_automatic_selection_when_the_list_fails", async () => {
  const { calls } = await openDialog({
    [SEARCH]: searchAnswer([release("Pack", 0)], undefined, { file_choice: true }),
    [PREVIEW]: { body: { status: "unavailable", reason: "no_files" } },
    [GRAB]: { body: { download: { id: "d1" } } },
  });
  await waitFor(() => expect(titles()).toHaveLength(1));
  fireEvent.click(element("choose-files-0"));
  expect(await screen.findByText("The torrent did not list any files.")).toBeInTheDocument();
  fireEvent.click(element("file-choice-auto"));
  await waitFor(() => {
    const body = calls.find((call) => call.path === "/api/v1/indexers/grab")?.body;
    expect(body).toMatchObject({ media_item_id: MOVIE });
    expect(body).not.toHaveProperty("file_choice");
  });
});

test("choose_files_marks_a_release_that_is_already_downloading", async () => {
  await openDialog({
    [SEARCH]: searchAnswer([release("Pack", 0)], undefined, { file_choice: true }),
    [PREVIEW]: { body: { status: "unavailable", reason: "duplicate_download" } },
  });
  await waitFor(() => expect(titles()).toHaveLength(1));
  fireEvent.click(element("choose-files-0"));
  const alert = await within(await waitFor(() => element("file-choice-box"))).findByRole("alert");
  expect(alert).toHaveTextContent("Already downloading");
  expect(document.getElementById("file-choice-auto")).toBeNull();
  fireEvent.click(element("file-choice-cancel"));
  expect(document.getElementById("file-choice-modal")).toBeNull();
  expect(document.getElementById("choose-files-0")).toBeNull();
  expect(element("manual-search-result-0")).toHaveTextContent("Already downloading");
});

test("seeder_counts_are_cut_off_never_rounded_up", () => {
  expect([9_999, 12_399, 20_000, 123_999, 1_290_000, 12_900_000].map(formatSeeders)).toEqual([
    "9999",
    "12.3k",
    "20k",
    "123k",
    "1.2M",
    "12M",
  ]);
});

const DOWNLOAD = "00000000-0000-4000-8000-0000000000d1";
const GRAB_STATUS = `GET /api/v1/downloads/${DOWNLOAD}/grab`;
const grabbedDownload = { download: { id: DOWNLOAD, title: "Harbor.Lights.2031" } };

/** Grabs the only release of the dialog, without closing it. */
async function grabRelease(extra: Parameters<typeof stubApi>[0]) {
  vi.stubGlobal("EventSource", FakeEventSource);
  const opened = await openDialog({
    [SEARCH]: searchAnswer([release("Pack", 0)]),
    [GRAB]: { body: grabbedDownload },
    ...extra,
  });
  await waitFor(() => expect(titles()).toHaveLength(1));
  fireEvent.click(element("manual-download-0"));
  await screen.findByTitle("Grabbing…");
  await waitFor(() =>
    expect(opened.calls.some((call) => call.path === "/api/v1/indexers/grab")).toBe(true),
  );
  return opened;
}

test("a_finished_grab_marks_its_row_and_names_the_download_in_the_dialog", async () => {
  await grabRelease({ [GRAB_STATUS]: { body: { status: "pending", reason: null } } });
  act(() => FakeEventSource.last!.emit("download.grab_completed", { download_id: DOWNLOAD }));
  expect(await screen.findByTitle("Grabbed")).toBeInTheDocument();
  expect(element("manual-search-blocking")).toHaveTextContent(
    "“Harbor.Lights.2031” is already downloading.",
  );
});

test("a_grab_whose_event_is_lost_is_settled_from_its_download", async () => {
  await grabRelease({
    [GRAB_STATUS]: [
      { body: { status: "pending", reason: null } },
      { body: { status: "completed", reason: null } },
    ],
  });
  expect(await screen.findByTitle("Grabbed", {}, { timeout: 9000 })).toBeInTheDocument();
}, 15_000);

test("a_failed_grab_whose_event_is_lost_shows_why", async () => {
  await grabRelease({
    [GRAB_STATUS]: { body: { status: "failed", reason: "Client is offline" } },
  });
  expect(await screen.findByText("Client is offline", {}, { timeout: 6000 })).toBeInTheDocument();
}, 15_000);

test("a_grab_whose_row_is_gone_is_not_called_a_duplicate", async () => {
  await grabRelease({ [GRAB_STATUS]: { status: 404, body: {} } });
  expect(
    await screen.findByText("It was removed or is already downloading", {}, { timeout: 6000 }),
  ).toBeInTheDocument();
  expect(screen.queryByTitle("Already downloading")).not.toBeInTheDocument();
}, 15_000);
