import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";
import { groupDomKey } from "./importModel";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  localStorage.clear();
});
beforeEach(() => localStorage.clear());

type Routes = Parameters<typeof stubApi>[0];

const LIB = "00000000-0000-4000-8000-0000000000b1";
const LIB2 = "00000000-0000-4000-8000-0000000000b2";
const RUN = "10000000-0000-4000-8000-000000000001";
const CAND = "20000000-0000-4000-8000-000000000001";

function library(id: string, path: string, type: string, over: Record<string, unknown> = {}) {
  return {
    library_path_id: id,
    path,
    library_type: type,
    pending: 0,
    ready: 0,
    needs_attention: 0,
    no_match: 0,
    queued: 0,
    ignored: 0,
    ...over,
  };
}

function libraryCounts(libs: unknown[]) {
  const pending = libs.reduce<number>((n, l) => {
    if (typeof l === "object" && l !== null && "pending" in l && typeof l.pending === "number") {
      return n + l.pending;
    }
    return n;
  }, 0);
  return { libraries: libs, pending };
}

function run(over: Record<string, unknown> = {}) {
  return {
    id: RUN,
    library_path_id: LIB,
    mode: "review",
    status: "running",
    phase: "scanning",
    files_discovered: 0,
    files_matched: 0,
    files_linked: 0,
    current_file: null,
    error: null,
    started_at: "2026-12-15T00:00:00Z",
    finished_at: null,
    inserted_at: "2026-12-15T00:00:00Z",
    updated_at: "2026-12-15T00:00:00Z",
    user_id: null,
    ...over,
  };
}

function bandCounts(over: Record<string, unknown> = {}) {
  return { ready: 0, needs_attention: 0, no_match: 0, queued: 0, ignored: 0, total: 0, ...over };
}

function group(over: Record<string, unknown> = {}) {
  return {
    anchor_key: "the matrix",
    library_path_id: LIB,
    display_title: "The Matrix",
    file_count: 1,
    provider_type: "tmdb",
    provider_id: "603",
    suggested_title: "The Matrix",
    suggested_year: 1999,
    media_type: "movie",
    min_confidence: 0.95,
    provider_count: 1,
    band: "ready",
    dismissed: false,
    queued: false,
    queue_error: null,
    error_count: 0,
    distinct_error_count: 0,
    returned_count: 0,
    ...over,
  };
}

function candidate(over: Record<string, unknown> = {}) {
  return {
    id: CAND,
    library_path_id: LIB,
    anchor_key: "the matrix",
    relative_path: "The Matrix (1999)/The.Matrix.1999.mkv",
    size: 1,
    mtime: null,
    parsed_info: { type: "movie" },
    season_number: null,
    episode_number: null,
    episodes: [],
    provider_type: "tmdb",
    provider_id: "603",
    tmdb_id: 603,
    tvdb_id: null,
    title: "The Matrix",
    year: 1999,
    media_type: "movie",
    confidence: 0.95,
    attempts: 0,
    last_error: null,
    next_retry_at: null,
    dismissed_at: null,
    discovered_at: "2026-12-15T00:00:00Z",
    queued_op: null,
    queued_at: null,
    queue_error: null,
    returned_at: null,
    inserted_at: "2026-12-15T00:00:00Z",
    updated_at: "2026-12-15T00:00:00Z",
    ...over,
  };
}

function page(groups: unknown[], counts = bandCounts()) {
  return { candidates: [], groups, total: groups.length, band_counts: counts };
}

function base(extra: Routes = {}): Routes {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/library/import/libraries": {
      body: libraryCounts([library(LIB, "/media/Series", "series")]),
    },
    "GET /api/v1/library/import/runs/active": { body: [] },
    "GET /api/v1/library/import/runs/last": { body: null },
    "GET /api/v1/library/import/candidates": { body: page([]) },
    ...extra,
  };
}

const candidatesCalls = (calls: { path: string }[]) =>
  calls
    .filter((c) => c.path.startsWith("/api/v1/library/import/candidates?"))
    .map((c) => new URL(`http://x${c.path}`).searchParams);

test("import_redirects_review_to_import", async () => {
  stubApi(base());
  const { router } = renderApp("/review");
  expect(await screen.findByRole("heading", { level: 1, name: "Import" })).toBeInTheDocument();
  await waitFor(() => expect(router.state.location.pathname).toBe("/import"));
});

test("import_renders_picker_tabs_with_counts_and_active_indicator", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/library/import/libraries": {
        body: libraryCounts([
          library(LIB, "/media/Movies", "movies", { pending: 2 }),
          library(LIB2, "/media/TV", "series", { pending: 5 }),
        ]),
      },
      "GET /api/v1/library/import/runs/active": {
        body: [run({ library_path_id: LIB2 })],
      },
    }),
  );
  renderApp("/import");
  await screen.findByRole("heading", { level: 1, name: "Import" });
  const tabA = await screen.findByRole("tab", { name: /Movies/ });
  const tabB = screen.getByRole("tab", { name: /TV/ });
  expect(tabA).toHaveAttribute("aria-selected", "true");
  expect(tabB).toHaveAttribute("aria-selected", "false");
  expect(tabA).toHaveTextContent("2");
  expect(tabB).toHaveTextContent("5");
  expect(within(tabB).getByLabelText("Scan in progress")).toBeInTheDocument();
  expect(within(tabA).queryByLabelText("Scan in progress")).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: /Start scan/ })).toBeInTheDocument();
  expect(document.getElementById("run-progress")).toBeNull();
  expect(candidatesCalls(calls).some((q) => q.get("library_path_id") === LIB)).toBe(true);

  fireEvent.click(tabB);
  await waitFor(() => expect(tabB).toHaveAttribute("aria-selected", "true"));
  expect(await screen.findByText("Scanning library")).toBeInTheDocument();
  expect(document.getElementById("run-progress")).not.toBeNull();
  expect(document.getElementById("band-all")).toBeNull();
});

test("import_empty_and_error_states", async () => {
  stubApi(base());
  renderApp("/import");
  expect(await screen.findByText("Nothing to review")).toBeInTheDocument();
  expect(screen.getByText("Every file in this library is linked.")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: /Start scan/ })).toBeInTheDocument();

  vi.unstubAllGlobals();
  stubApi(
    base({
      "GET /api/v1/library/import/libraries": {
        status: 500,
        body: { error: { code: "internal", message: "boom" } },
      },
    }),
  );
  renderApp("/import");
  expect((await screen.findAllByText("An error occurred")).length).toBeGreaterThan(0);
});

test("import_shows_no_importable_library_alert", async () => {
  stubApi(
    base({
      "GET /api/v1/library/import/libraries": { body: libraryCounts([]) },
    }),
  );
  renderApp("/import");
  expect(
    await screen.findByText(
      "There is no movie or TV library to import yet. Add one under Settings, then come back.",
    ),
  ).toBeInTheDocument();
  expect(document.getElementById("library-tabs")).toBeNull();
});

test("import_starts_unattended_run_and_stops_it", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/library/import/runs/active": [
        { body: [] },
        { body: [run()] },
        { body: [run({ status: "stopping" })] },
      ],
      "POST /api/v1/library/import/runs": { status: 201, body: run() },
      [`POST /api/v1/library/import/runs/${RUN}/stop`]: {
        body: run({ status: "stopping" }),
      },
    }),
  );
  renderApp("/import");
  const start = await screen.findByRole("button", { name: /Start scan/ });
  expect(screen.getByRole("checkbox", { name: /Automatically import/ })).toBeChecked();
  fireEvent.click(start);

  expect(await screen.findByText("Finding files")).toBeInTheDocument();
  const started = calls.find(
    (c) => c.method === "POST" && c.path === "/api/v1/library/import/runs",
  );
  expect(started?.body).toEqual({ library_path_id: LIB, mode: "unattended" });
  expect(document.getElementById("band-all")).toBeNull();

  const stop = document.getElementById("stop-run-button") as HTMLButtonElement;
  fireEvent.click(stop);
  expect(await screen.findByText("Stopping")).toBeInTheDocument();
  const stopped = calls.find((c) => c.method === "POST" && c.path.endsWith(`/runs/${RUN}/stop`));
  expect(stopped).toBeTruthy();
  await waitFor(() => expect(stop.disabled).toBe(true));
});

test("import_auto_import_off_starts_review_run", async () => {
  const calls = stubApi(
    base({
      "GET /api/v1/library/import/runs/active": [{ body: [] }, { body: [run({ mode: "review" })] }],
      "POST /api/v1/library/import/runs": { status: 201, body: run({ mode: "review" }) },
    }),
  );
  renderApp("/import");
  const toggle = await screen.findByRole("checkbox", { name: /Automatically import/ });
  fireEvent.click(toggle);
  expect(toggle).not.toBeChecked();
  fireEvent.click(screen.getByRole("button", { name: /Start scan/ }));
  expect(await screen.findByText("Finding files")).toBeInTheDocument();
  const started = calls.find(
    (c) => c.method === "POST" && c.path === "/api/v1/library/import/runs",
  );
  expect(started?.body).toEqual({ library_path_id: LIB, mode: "review" });
});

test("import_band_search_and_pagination", async () => {
  const groups = Array.from({ length: 51 }, (_, i) => {
    const n = String(i + 1).padStart(3, "0");
    return group({ anchor_key: `g-${n}`, display_title: `Show ${n}` });
  });
  const calls = stubApi(
    base({
      "GET /api/v1/library/import/candidates": {
        body: page(groups, bandCounts({ ready: 51, total: 51 })),
      },
    }),
  );
  renderApp("/import");
  expect(await screen.findByText("Show 001")).toBeInTheDocument();
  expect(screen.queryByText("Show 051")).not.toBeInTheDocument();
  expect(document.getElementById("band-all")).toHaveTextContent("All51");
  expect(document.getElementById("band-ready")).toHaveTextContent("Ready51");
  expect((document.getElementById("prev-page") as HTMLButtonElement).disabled).toBe(true);

  fireEvent.click(document.getElementById("next-page")!);
  expect(await screen.findByText("Show 051")).toBeInTheDocument();
  expect(screen.queryByText("Show 001")).not.toBeInTheDocument();
  expect((document.getElementById("next-page") as HTMLButtonElement).disabled).toBe(true);

  fireEvent.click(document.getElementById("prev-page")!);
  expect(await screen.findByText("Show 001")).toBeInTheDocument();

  fireEvent.click(document.getElementById("band-ready")!);
  await waitFor(() =>
    expect(
      candidatesCalls(calls).some(
        (q) => q.get("band") === "ready" && q.get("status") === "pending",
      ),
    ).toBe(true),
  );

  fireEvent.click(await screen.findByRole("checkbox", { name: "Select Show 001" }));
  expect(screen.getByText("1 group selected")).toBeInTheDocument();
  const search = screen.getByPlaceholderText("Search folder…");
  fireEvent.change(search, { target: { value: "matrix" } });
  await waitFor(
    () => expect(candidatesCalls(calls).some((q) => q.get("q") === "matrix")).toBe(true),
    { timeout: 2000 },
  );
  expect(await screen.findByText("0 groups selected")).toBeInTheDocument();
});

test("import_selection_accept_dismiss_delete_payloads", async () => {
  const matrix = group({ anchor_key: "the matrix", display_title: "The Matrix", band: "ready" });
  const junk = group({
    anchor_key: "junk",
    display_title: "Junk",
    file_count: 2,
    provider_type: null,
    provider_id: null,
    suggested_title: null,
    suggested_year: null,
    media_type: "tv_show",
    band: "no_match",
  });
  const calls = stubApi(
    base({
      "GET /api/v1/library/import/candidates": {
        body: page([matrix, junk], bandCounts({ ready: 1, no_match: 1, total: 2 })),
      },
      "POST /api/v1/library/import/candidates/accept": {
        status: 202,
        body: { queued: 1, skipped: 0 },
      },
      "POST /api/v1/library/import/candidates/dismiss": { body: { updated: 1 } },
      "POST /api/v1/library/import/candidates/delete/count": { body: { files: 3 } },
      "POST /api/v1/library/import/candidates/delete": {
        status: 202,
        body: { files: 3 },
      },
    }),
  );
  renderApp("/import");
  await screen.findByText("The Matrix");

  // Page selection accept.
  fireEvent.click(screen.getByRole("checkbox", { name: "Select The Matrix" }));
  expect(screen.getByText("1 group selected")).toBeInTheDocument();
  fireEvent.click(document.getElementById("accept-selected")!);
  expect(await screen.findByText("Queued 1 group for import.")).toBeInTheDocument();
  const acceptCalls = () =>
    calls.filter(
      (c) => c.method === "POST" && c.path === "/api/v1/library/import/candidates/accept",
    );
  expect(acceptCalls().at(-1)?.body).toEqual({
    library_path_id: LIB,
    status: "pending",
    anchor_keys: ["the matrix"],
  });

  // Dismiss one selected group.
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Junk" }));
  fireEvent.click(document.getElementById("dismiss-selected")!);
  expect(await screen.findByText("Dismissed 1 group.")).toBeInTheDocument();
  const dismiss = calls.find(
    (c) => c.method === "POST" && c.path === "/api/v1/library/import/candidates/dismiss",
  );
  expect(dismiss?.body).toEqual({
    library_path_id: LIB,
    status: "pending",
    anchor_keys: ["junk"],
  });

  // Select page, then select all matching and exclude one anchor.
  fireEvent.click(screen.getByRole("checkbox", { name: "Select The Matrix" }));
  fireEvent.click(document.getElementById("select-current-page")!);
  expect(await screen.findByText("2 groups selected")).toBeInTheDocument();
  fireEvent.click(document.getElementById("clear-selection")!);
  await waitFor(() => expect(screen.queryByText("2 groups selected")).not.toBeInTheDocument());

  fireEvent.click(screen.getByRole("checkbox", { name: "Select The Matrix" }));
  fireEvent.click(document.getElementById("select-all-matching")!);
  expect(await screen.findByText("2 groups selected")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Junk" }));
  expect(await screen.findByText("1 group selected")).toBeInTheDocument();
  fireEvent.click(document.getElementById("accept-selected")!);
  await waitFor(() => expect(acceptCalls().length).toBe(2));
  expect(acceptCalls().at(-1)?.body).toEqual({
    library_path_id: LIB,
    status: "pending",
    all_matching: true,
    band: "all",
    excluded_anchor_keys: ["junk"],
  });

  // Delete files with count confirmation and expected_files.
  await waitFor(() => expect(document.getElementById("bulk-bar")).toBeNull());
  fireEvent.click(screen.getByRole("checkbox", { name: "Select The Matrix" }));
  fireEvent.click(screen.getByRole("checkbox", { name: "Select Junk" }));
  fireEvent.click(document.getElementById("delete-selected")!);
  const dialog = await screen.findByRole("dialog");
  expect(
    within(dialog).getByText(
      "Permanently delete 3 files in 2 groups from disk? This cannot be undone.",
    ),
  ).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Delete files" }));
  expect(await screen.findByText("Deleting 3 files in the background.")).toBeInTheDocument();
  const deletion = calls.find(
    (c) => c.method === "POST" && c.path === "/api/v1/library/import/candidates/delete",
  );
  expect(deletion?.body).toEqual({
    library_path_id: LIB,
    status: "pending",
    anchor_keys: ["junk", "the matrix"],
    expected_files: 3,
  });
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

test("import_member_expansion_and_episode_edit", async () => {
  const show = group({
    anchor_key: "my-show",
    display_title: "My Show",
    media_type: "tv_show",
    provider_type: "tvdb",
    provider_id: "81189",
    band: "needs_attention",
    min_confidence: 0.7,
  });
  const member = candidate({
    anchor_key: "my-show",
    relative_path: "My Show/Season 01/My.Show.S01E01.mkv",
    media_type: "tv_show",
    parsed_info: { type: "tv_show", season: 1, episodes: [1] },
    season_number: 1,
    episode_number: 1,
    episodes: [1],
    provider_type: "tvdb",
    provider_id: "81189",
    tmdb_id: null,
    tvdb_id: 81189,
    title: "My Show",
  });
  const updated = {
    ...member,
    parsed_info: { type: "tv_show", season: 2, episodes: [8] },
    season_number: 2,
    episode_number: 8,
    episodes: [8],
  };
  const calls = stubApi(
    base({
      "GET /api/v1/library/import/candidates": {
        body: page([show], bandCounts({ needs_attention: 1, total: 1 })),
      },
      "GET /api/v1/library/import/groups/my-show/members": {
        body: { candidates: [member], total: 1 },
      },
      [`PATCH /api/v1/library/import/candidates/${CAND}/episode`]: { body: updated },
    }),
  );
  renderApp("/import");
  await screen.findByText("My Show");
  const toggle = document.getElementById(`group-toggle-${groupDomKey("my-show")}`)!;
  expect(toggle.querySelector("svg")).toBeInTheDocument();
  fireEvent.click(toggle);

  expect(await screen.findByText("My.Show.S01E01.mkv")).toBeInTheDocument();
  expect(screen.getByText("My Show/Season 01")).toBeInTheDocument();
  expect(screen.getByText("S01E01")).toBeInTheDocument();
  const season = screen.getByLabelText("Season for My.Show.S01E01.mkv");
  const episode = screen.getByLabelText("Episode for My.Show.S01E01.mkv");
  expect(season).toHaveValue(1);
  expect(episode).toHaveValue(1);
  fireEvent.change(season, { target: { value: "2" } });
  fireEvent.change(episode, { target: { value: "8" } });

  await waitFor(
    () => {
      const patch = calls.find(
        (c) =>
          c.method === "PATCH" && c.path === `/api/v1/library/import/candidates/${CAND}/episode`,
      );
      expect(patch?.body).toEqual({ season: "2", episode: "8" });
    },
    { timeout: 2000 },
  );
  expect(await screen.findByText("S02E08")).toBeInTheDocument();
});

test("import_match_modal_searches_and_applies_a_match", async () => {
  const matched = group({
    anchor_key: "peter potamus",
    display_title: "The Peter Potamus Show",
    suggested_title: "The Peter Potamus Show",
    media_type: "tv_show",
    provider_type: "tvdb",
    provider_id: "9999",
    band: "needs_attention",
    min_confidence: 0.7,
  });
  const calls = stubApi(
    base({
      "GET /api/v1/library/import/candidates": {
        body: page([matched], bandCounts({ needs_attention: 1, total: 1 })),
      },
      "GET /api/v1/metadata/discover": {
        body: {
          category: "search",
          media_type: "tv_show",
          page: 1,
          total_pages: 1,
          restricted: false,
          results: [
            {
              provider: "tvdb",
              provider_id: "81189",
              title: "The Real Show",
              year: 2019,
              media_type: "tv_show",
              poster_path: "/poster.jpg",
              genre_ids: [],
              origin_country: [],
              library_item_id: null,
              ignored: false,
            },
          ],
        },
      },
      "POST /api/v1/library/import/groups/peter%20potamus/match": {
        body: { updated: 1 },
      },
    }),
  );
  renderApp("/import");
  await screen.findByText("The Peter Potamus Show");
  const change = document.getElementById(
    `change-match-${groupDomKey("peter potamus")}`,
  )! as HTMLButtonElement;
  expect(change).toHaveTextContent("Change match");
  fireEvent.click(change);

  const dialog = await screen.findByRole("dialog");
  const input = within(dialog).getByPlaceholderText("Search by title…");
  expect(input).toHaveValue("The Peter Potamus Show");

  const result = await within(dialog).findByText("The Real Show", {}, { timeout: 2000 });
  expect(result).toBeInTheDocument();
  const img = dialog.querySelector("img");
  expect(img).toHaveAttribute("src", "https://image.tmdb.org/t/p/w92/poster.jpg");
  const searchCall = calls.find((c) => c.path.startsWith("/api/v1/metadata/discover?"));
  const params = new URL(`http://x${searchCall!.path}`).searchParams;
  expect(params.get("type")).toBe("tv_show");
  expect(params.get("q")).toBe("The Peter Potamus Show");

  fireEvent.click(document.getElementById("match-result-81189-tvdb")!);
  expect(await screen.findByText("Updated the match for this group.")).toBeInTheDocument();
  const applied = calls.find(
    (c) => c.method === "POST" && c.path.includes("/groups/peter%20potamus/match"),
  );
  expect(applied?.body).toEqual({
    provider_type: "tvdb",
    provider_id: "81189",
    title: "The Real Show",
    year: 2019,
    media_type: "tv_show",
  });
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
});

test("import_create_local_show_from_folder", async () => {
  const noMatch = group({
    anchor_key: "les mots de passe partout",
    display_title: "Les Mots De Passe Partout",
    file_count: 2,
    provider_type: null,
    provider_id: null,
    suggested_title: null,
    suggested_year: null,
    media_type: "tv_show",
    band: "no_match",
  });
  const calls = stubApi(
    base({
      "GET /api/v1/library/import/candidates": {
        body: page([noMatch], bandCounts({ no_match: 1, total: 1 })),
      },
      "POST /api/v1/library/import/groups/les%20mots%20de%20passe%20partout/local-show": [
        { status: 201, body: { media_item_id: "30000000-0000-4000-8000-000000000001" } },
        {
          status: 409,
          body: { error: { code: "conflict", message: "Local show already created" } },
        },
      ],
      "GET /api/v1/library/import/groups/les%20mots%20de%20passe%20partout/members": {
        body: { candidates: [], total: 1 },
      },
    }),
  );
  renderApp("/import");
  await screen.findByText("Les Mots De Passe Partout");
  const domKey = groupDomKey("les mots de passe partout");
  expect(document.getElementById(`change-match-${domKey}`)).toHaveTextContent("Identify");
  const create = document.getElementById(`create-local-${domKey}`) as HTMLButtonElement;
  fireEvent.click(create);

  expect(
    await screen.findByText(
      "Created Les Mots De Passe Partout and linked 1 of 2 files. 1 had no episode number.",
    ),
  ).toBeInTheDocument();
  const localCall = calls.find((c) => c.method === "POST" && c.path.includes("/local-show"));
  expect(localCall?.path).toContain(`library_path_id=${LIB}`);
  expect(localCall?.body).toBeUndefined();

  await waitFor(() =>
    expect(
      calls.some(
        (c) => c.method === "GET" && c.path.startsWith("/api/v1/library/import/candidates?"),
      ),
    ).toBe(true),
  );
  fireEvent.click(document.getElementById(`create-local-${domKey}`)!);
  expect(
    await screen.findByText("That show was already created from this folder."),
  ).toBeInTheDocument();
});

test("import_shows_persisted_failed_and_stopped_outcomes", async () => {
  stubApi(
    base({
      "GET /api/v1/library/import/runs/last": {
        body: run({
          status: "failed",
          phase: "finished",
          error: ":not_found",
        }),
      },
    }),
  );
  renderApp("/import");
  expect(await screen.findByText("Scan failed")).toBeInTheDocument();
  expect(screen.getByText(":not_found")).toBeInTheDocument();
  expect(screen.getByText("Error details")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: /Start scan/ })).toBeInTheDocument();

  vi.unstubAllGlobals();
  stubApi(
    base({
      "GET /api/v1/library/import/runs/last": {
        body: run({
          status: "stopped",
          phase: "finished",
          error: "Interrupted by restart",
        }),
      },
    }),
  );
  renderApp("/import");
  expect(await screen.findByText("Scan stopped")).toBeInTheDocument();
  expect(screen.getByText("What happened")).toBeInTheDocument();
  expect(screen.getByText("Interrupted by restart")).toBeInTheDocument();
});

test("import_summarizes_what_an_unattended_run_imported", async () => {
  const titles = Array.from({ length: 21 }, (_, i) => ({
    media_item_id: `30000000-0000-4000-8000-0000000000${String(i).padStart(2, "0")}`,
    media_type: i === 0 ? "tv_show" : "movie",
    title: `Title ${i}`,
    year: i === 0 ? 2008 : null,
    files: i === 0 ? 4 : 1,
  }));
  const calls = stubApi(
    base({
      "GET /api/v1/library/import/runs/last": {
        body: run({ mode: "unattended", status: "done", files_matched: 26, files_linked: 24 }),
      },
      [`GET /api/v1/library/import/runs/${RUN}/titles`]: [
        { body: { titles: titles.slice(0, 20), total: 21 } },
        { body: { titles: titles.slice(20), total: 21 } },
      ],
    }),
  );
  renderApp("/import");
  const summary = await screen.findByRole("region", { name: "Imported automatically" });
  expect(summary).toHaveTextContent(
    "The last scan imported 24 files. 2 files were left for review.",
  );
  const show = await within(summary).findByRole("link", { name: "Title 0 (2008)" });
  expect(show).toHaveAttribute("href", `/media/${titles[0]?.media_item_id}`);
  expect(show.closest("li")).toHaveTextContent("4 files");
  expect(within(summary).queryByText("Title 20")).toBeNull();
  fireEvent.click(within(summary).getByRole("button", { name: "Show more" }));
  expect(await within(summary).findByText("Title 20")).toBeInTheDocument();
  expect(calls.at(-1)?.path).toContain("offset=20");
  expect(within(summary).queryByRole("button", { name: "Show more" })).toBeNull();
});

test("import_summary_says_when_nothing_was_new", async () => {
  const last = { body: run({ mode: "unattended", status: "done" }) };
  stubApi(base({ "GET /api/v1/library/import/runs/last": last }));
  renderApp("/import");
  expect(await screen.findByText("The last scan found no new files.")).toBeInTheDocument();
});

test("import_summary_does_not_count_the_files_a_stopped_run_left", async () => {
  stubApi(
    base({
      "GET /api/v1/library/import/runs/last": {
        body: run({ mode: "unattended", status: "stopped", files_matched: 50, files_linked: 40 }),
      },
      [`GET /api/v1/library/import/runs/${RUN}/titles`]: { body: { titles: [], total: 0 } },
    }),
  );
  renderApp("/import");
  const summary = await screen.findByRole("region", { name: "Imported automatically" });
  expect(summary).toHaveTextContent("The last scan imported 40 files.");
  expect(summary).not.toHaveTextContent("left for review");
});

test("import_summary_is_hidden_after_a_review_run", async () => {
  stubApi(
    base({
      "GET /api/v1/library/import/runs/last": { body: run({ status: "done", files_matched: 3 }) },
    }),
  );
  renderApp("/import");
  await screen.findByText("Nothing to review");
  expect(screen.queryByText("Imported automatically")).toBeNull();
});

test("import_clear_results_and_import_all_payloads", async () => {
  const calls = stubApi(
    base({
      "POST /api/v1/library/import/candidates/accept-all": {
        status: 202,
        body: { queued: 2, skipped: 1 },
      },
      "POST /api/v1/library/import/clear": { body: { candidates: 3 } },
    }),
  );
  renderApp("/import");
  await screen.findByRole("heading", { level: 2, name: "Review" });
  vi.spyOn(window, "confirm").mockReturnValue(true);

  fireEvent.click(document.getElementById("import-all-results")!);
  expect(
    await screen.findByText("Queued 2 groups for import. 1 skipped, nothing to import from."),
  ).toBeInTheDocument();
  const acceptAll = calls.find(
    (c) => c.method === "POST" && c.path === "/api/v1/library/import/candidates/accept-all",
  );
  expect(acceptAll?.body).toEqual({ library_path_id: LIB });

  fireEvent.click(document.getElementById("clear-scan-results")!);
  expect(
    await screen.findByText("Cleared 3 scan results. Dismissed decisions are preserved."),
  ).toBeInTheDocument();
  const cleared = calls.find(
    (c) => c.method === "POST" && c.path === "/api/v1/library/import/clear",
  );
  expect(cleared?.body).toEqual({ library_path_id: LIB });
});
