import { File as NodeFile } from "node:buffer";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { clearFlash } from "../../../components/Flash";
import { Events, FILE, file, ID, ITEM, item, open, show } from "./testItem";

const EPISODE = "00000000-0000-4000-8000-00000000e001";
const DOWNLOADS = `/api/v1/downloads/items/${ID}`;
const TRANSCODES = `/api/v1/streaming/items/${ID}/transcodes`;

beforeEach(() => {
  vi.stubGlobal("EventSource", Events);
  URL.createObjectURL = () => "blob:preview";
  URL.revokeObjectURL = () => {};
});
afterEach(() => {
  vi.unstubAllGlobals();
  clearFlash("info");
  clearFlash("error");
});

const byId = (id: string) => document.getElementById(id);
const click = async (id: string) => {
  await waitFor(() => expect(byId(id)).toBeInTheDocument());
  fireEvent.click(byId(id) as HTMLElement);
};

const download = (over: Record<string, unknown> = {}) => ({
  id: "d1",
  title: "Harbor.Lights.1080p-GRP",
  status: "downloading",
  progress: 41.6,
  eta: 120,
  size: 100,
  episode_id: null,
  season_pack: null,
  episode_ids: [],
  in_client: true,
  error_message: null,
  import_failure_reason: null,
  import_last_error: null,
  completed_at: null,
  imported_at: null,
  ...over,
});

const downloads = (...rows: unknown[]) => ({
  [`GET ${DOWNLOADS}`]: { body: { downloads: rows } },
});

/** A show whose only episode has no file. */
const wanted = (over: Record<string, unknown> = {}) => {
  const body = show();
  const [season] = body.seasons as { episodes: Record<string, unknown>[] }[];
  const [episode] = season?.episodes ?? [];
  return {
    ...body,
    seasons: [
      {
        ...season,
        available: 0,
        size: 0,
        episodes: [{ ...episode, status: "missing", files: [], ...over }],
      },
    ],
  };
};

// Poster picker

const PICKER = {
  [`GET /api/v1/metadata/items/${ID}/posters`]: {
    body: {
      posters: [
        { source: "tmdb", path: "/one.jpg", language: "en" },
        { source: "tvdb", path: "https://img.test/two.jpg", language: null },
      ],
    },
  },
  [`GET ${ITEM}/poster-candidates`]: {
    body: { files: [{ library_path_id: "lp1", relative_path: "Harbor/a b.jpg", name: "a b.jpg" }] },
  },
};

test("a_provider_poster_is_chosen", async () => {
  const { sent } = open(item({ poster_path: "/one.jpg", poster_override: false }), {
    ...PICKER,
    [`PUT ${ITEM}/poster`]: { status: 204 },
  });
  await click("poster-edit-button");
  await click("poster-option-1");
  expect(within(byId("poster-option-0") as HTMLElement).getByText("Current")).toBeInTheDocument();
  expect(byId("poster-option-1")).toHaveAttribute("aria-pressed", "true");
  expect(byId("poster-reset")).toBeNull();
  await click("poster-save");
  expect(await screen.findByText("Poster updated")).toBeInTheDocument();
  expect(sent("PUT", `${ITEM}/poster`)[0]?.body).toEqual({ path: "https://img.test/two.jpg" });
  expect(byId("poster-picker")).toBeNull();
  expect(sent("GET", ITEM).length).toBeGreaterThan(1);
});

test("an_image_of_the_items_folder_is_chosen_and_a_refusal_is_explained", async () => {
  const { sent } = open(item(), {
    ...PICKER,
    [`PUT ${ITEM}/poster`]: { status: 404, body: { error: { code: "file_not_found" } } },
  });
  await click("poster-edit-button");
  await click("poster-tab-folder");
  await click("poster-candidate-0");
  expect(byId("poster-candidate-0")?.querySelector("img")).toHaveAttribute(
    "src",
    `/media/${ID}/poster-candidates/lp1/Harbor/a%20b.jpg`,
  );
  await click("poster-save");
  expect(
    await screen.findByText("That file is no longer in the item's folder."),
  ).toBeInTheDocument();
  expect(sent("PUT", `${ITEM}/poster`)[0]?.body).toEqual({
    library_path_id: "lp1",
    relative_path: "Harbor/a b.jpg",
  });
});

test("an_image_is_uploaded_once_it_is_one", async () => {
  const { sent } = open(item(), { ...PICKER, [`PUT ${ITEM}/poster/upload`]: { status: 204 } });
  await click("poster-edit-button");
  await click("poster-tab-upload");
  const input = () => screen.getByLabelText("JPEG, PNG or WebP, up to 10 MB.");
  fireEvent.change(input(), { target: { files: [new File(["{}"], "notes.txt")] } });
  expect(
    await screen.findByText("That file is not a JPEG, PNG or WebP image."),
  ).toBeInTheDocument();
  expect(byId("poster-save")).toBeDisabled();
  fireEvent.click(screen.getByRole("button", { name: "Remove" }));
  // Node's `Request` reads Node's own `File`, not jsdom's.
  fireEvent.change(input(), { target: { files: [new NodeFile(['"image"'], "poster.PNG")] } });
  await click("poster-save");
  expect(await screen.findByText("Poster updated")).toBeInTheDocument();
  expect(sent("PUT", `${ITEM}/poster/upload`)[0]?.body).toBe("image");
});

test("a_chosen_poster_is_reset_and_failed_providers_can_be_asked_again", async () => {
  const { sent } = open(item({ poster_path: "/one.jpg", poster_override: true }), {
    ...PICKER,
    [`GET /api/v1/metadata/items/${ID}/posters`]: [
      { status: 503, body: {} },
      { body: { posters: [] } },
    ],
    [`DELETE ${ITEM}/poster`]: { status: 204 },
  });
  await click("poster-edit-button");
  fireEvent.click(await screen.findByRole("button", { name: "Retry" }));
  expect(
    await screen.findByText("The metadata provider has no posters for this title."),
  ).toBeInTheDocument();
  await click("poster-reset");
  expect(await screen.findByText("Poster updated")).toBeInTheDocument();
  expect(sent("DELETE", `${ITEM}/poster`)).toHaveLength(1);
});

test("readers_get_no_editing_controls", async () => {
  open(item({ files: [] }), {}, "readonly");
  await screen.findByRole("heading", { name: "Harbor Lights" });
  expect(byId("poster-edit-button")).toBeNull();
  expect(byId("find-file-button")).toBeNull();
});

// Find file

const SUGGESTIONS = `${ITEM}/file-suggestions`;
const suggestion = {
  candidate_id: "c1",
  name: "harbor.lights.mkv",
  folder: "/films/new",
  size: 1024,
  reasons: { same_title: true, title_similarity: 0.934, year: 2020, episode: null },
};

test("a_file_on_disk_is_attached_to_a_movie_without_one", async () => {
  const { sent } = open(item({ files: [] }), {
    [`GET ${SUGGESTIONS}`]: { body: { files: [suggestion] } },
    [`POST ${SUGGESTIONS}/attach`]: { body: { media_file_id: "f", name: "harbor.lights.mkv" } },
  });
  await click("find-file-button");
  const row = await waitFor(() => {
    const found = byId("find-file-candidate-c1");
    expect(found).not.toBeNull();
    return within(found as HTMLElement);
  });
  for (const text of ["Parked from this title", "Title 93%", "2020", "/films/new · 1.0 KB"]) {
    expect(row.getByText(text)).toBeInTheDocument();
  }
  await click("find-file-attach-c1");
  expect(await screen.findByText("Attached harbor.lights.mkv")).toBeInTheDocument();
  expect(sent("POST", `${SUGGESTIONS}/attach`)[0]?.body).toEqual({ candidate_id: "c1" });
  expect(byId("find-file-modal")).toBeNull();
});

test("a_scan_for_an_episodes_file_is_followed_to_its_end", async () => {
  const query = `${SUGGESTIONS}?episode_id=${EPISODE}`;
  const { sent } = open(wanted(), {
    [`GET ${SUGGESTIONS}`]: [
      { body: { files: [] } },
      { body: { files: [{ ...suggestion, reasons: { same_title: false } }] } },
    ],
    [`POST ${SUGGESTIONS}/scan`]: { body: { scans: [{ run_id: "r1", library: "Shows" }] } },
    [`POST ${SUGGESTIONS}/attach`]: { status: 409, body: { error: { code: "queued" } } },
  });
  fireEvent.click((await screen.findAllByRole("button", { name: /Pilot/ }))[0] as HTMLElement);
  await click(`find-file-episode-${EPISODE}`);
  expect(await screen.findByText("Find a file for S01E01")).toBeInTheDocument();
  await waitFor(() => expect(byId("find-file-empty")).toBeInTheDocument());
  await click("find-file-scan");
  expect(await screen.findByText("Scanning Shows...")).toBeInTheDocument();
  expect(sent("POST", `${SUGGESTIONS}/scan`)[0]?.body).toEqual({ episode_id: EPISODE });
  Events.emit("library.import_run_updated", { run: { id: "other", status: "done" } });
  expect(byId("find-file-scanning")).toBeInTheDocument();
  Events.emit("library.import_run_updated", { run: { id: "r1", status: "done" } });
  expect(byId("find-file-scanning")).toBeNull();
  await waitFor(() => expect(byId("find-file-attach-c1")).toBeInTheDocument(), { timeout: 3000 });
  expect(sent("GET", query).length).toBeGreaterThan(1);
  await click("find-file-attach-c1");
  expect(
    await screen.findByText("That file is already being imported or deleted"),
  ).toBeInTheDocument();
  expect(byId("find-file-modal")).toBeInTheDocument();
});

// Downloads

test("a_movies_download_shows_its_progress", async () => {
  open(item({ files: [] }), downloads(download({ status: "paused" })));
  await waitFor(() => expect(byId("active-download-alert")).toBeInTheDocument());
  expect(byId("active-download-progress")).toHaveAttribute("aria-valuenow", "42");
  expect(byId("active-download-heading")).toHaveTextContent("Downloading");
  expect(byId("active-download-state")).toHaveTextContent("Paused");
  expect(byId("active-download-eta")).toHaveTextContent("2m left");
  expect(screen.getByText("Harbor.Lights.1080p-GRP")).toBeInTheDocument();
});

test("a_season_pack_shows_on_its_episodes_and_season", async () => {
  open(wanted(), downloads(download({ season_pack: 1 })));
  await waitFor(() => expect(byId(`episode-${EPISODE}-download`)).toBeInTheDocument());
  expect(byId("active-download-heading")).toHaveTextContent("Downloading 1 episode");
  expect(byId("active-download-items")).toHaveTextContent("Season 1");
  const season = within(byId("season-1-toggle") as HTMLElement);
  expect(season.getByText("1 downloading")).toBeInTheDocument();
  expect(season.queryByText("1 missing")).toBeNull();
});

test("an_episode_without_a_file_lists_its_downloads", async () => {
  open(
    wanted(),
    downloads(
      download({ episode_id: EPISODE, status: "completed", import_failure_reason: "no space" }),
      download({ id: "d2", title: "Another", status: "completed" }),
    ),
  );
  fireEvent.click((await screen.findAllByRole("button", { name: /Pilot/ }))[0] as HTMLElement);
  const panel = within(byId(`episode-${EPISODE}-no-file`) as HTMLElement);
  expect(await panel.findByText("Import failed: no space")).toBeInTheDocument();
  expect(panel.queryByText("Another")).toBeNull();
});

test("a_grab_is_announced_and_a_failed_one_dismissed", async () => {
  const failed = download({
    status: "failed",
    in_client: false,
    error_message: "client unreachable",
  });
  const { sent } = open(item({ files: [] }), {
    [`GET ${DOWNLOADS}`]: [
      { body: { downloads: [download({ status: "grabbing", in_client: false })] } },
      { body: { downloads: [failed] } },
      { body: { downloads: [] } },
    ],
    "DELETE /api/v1/downloads/d1": { status: 204 },
  });
  expect(await screen.findByText("Sending to download client")).toBeInTheDocument();
  Events.emit("download.grab_failed", { download_id: "d1", reason: "client unreachable" });
  expect(
    await screen.findByText("Harbor.Lights.1080p-GRP — client unreachable"),
  ).toBeInTheDocument();
  await click("dismiss-failed-grab");
  await waitFor(() => expect(byId("failed-grab-alert")).toBeNull());
  expect(sent("DELETE", "/api/v1/downloads/d1")).toHaveLength(1);
});

test("the_episode_fetch_of_a_new_show_is_waited_for", async () => {
  open(show({ seasons: [] }), {
    [`GET /api/v1/metadata/items/${ID}/episode-fetch`]: { body: { pending: true } },
  });
  expect(await screen.findByText("Fetching episodes...")).toBeInTheDocument();
});

// Transcodes

test("a_file_is_transcoded_ahead_and_a_transcode_cancelled", async () => {
  const job = { media_file_id: FILE, resolution: "480p", status: "pending", progress: 0 };
  const { sent } = open(item(), {
    [`GET ${TRANSCODES}`]: {
      body: {
        transcodes: [
          { ...job, job_id: "j1" },
          { ...job, job_id: "j2", resolution: "1080p", status: "transcoding", progress: 0.256 },
        ],
      },
    },
    [`POST /api/v1/streaming/files/${FILE}/transcodes`]: { body: { ...job, job_id: "j3" } },
    "DELETE /api/v1/download/job/j2": { body: {} },
  });
  await waitFor(() => expect(byId(`transcodes-${FILE}`)).toHaveTextContent("480p queued"));
  expect(byId(`transcodes-${FILE}`)).toHaveTextContent("1080p 26%");
  expect(byId(`pre-transcode-${FILE}-1080p`)).toBeNull();
  await click(`pre-transcode-${FILE}-720p`);
  expect(await screen.findByText("Pre-transcode started for 720p")).toBeInTheDocument();
  expect(sent("POST", `/api/v1/streaming/files/${FILE}/transcodes`)[0]?.body).toEqual({
    resolution: "720p",
  });
  fireEvent.click(screen.getAllByRole("button", { name: "Cancel transcode" })[1] as HTMLElement);
  expect(await screen.findByText("Transcode cancelled")).toBeInTheDocument();
  expect(sent("DELETE", "/api/v1/download/job/j2")).toHaveLength(1);

  const before = sent("GET", TRANSCODES).length;
  Events.emit("streaming.job_updated", { job_id: "j1" });
  await waitFor(() => expect(sent("GET", TRANSCODES).length).toBeGreaterThan(before));
});

test("no_resolution_above_the_files_own_is_offered", async () => {
  open(item({ files: [file({ resolution: "720p" })] }));
  await waitFor(() => expect(byId(`pre-transcode-${FILE}-720p`)).toBeInTheDocument());
  expect(byId(`pre-transcode-${FILE}-1080p`)).toBeNull();
});

// Automatic search

const result = {
  media_item_id: ID,
  season_number: null,
  episode_id: null,
  indexers_searched: 2,
  results_found: 5,
  downloads_started: 0,
  error: null,
};

test("an_automatic_search_is_waited_for_and_its_result_told", async () => {
  open(item({ files: [] }), {
    [`POST ${ITEM}/search`]: { status: 202, body: { conflict: false } },
  });
  await click("auto-search-button");
  expect(await screen.findByText("Searching indexers for Harbor Lights...")).toBeInTheDocument();
  expect(byId("auto-search-button")).toBeDisabled();
  Events.emit("indexers.item_search_finished", { ...result, media_item_id: "another" });
  expect(byId("auto-search-button")).toBeDisabled();
  Events.emit("indexers.item_search_finished", result);
  expect(
    await screen.findByText(
      "Search complete: 2 indexer(s) searched, 5 result(s) found, but none matched quality criteria",
    ),
  ).toBeInTheDocument();
  expect(byId("auto-search-button")).toBeEnabled();
});

test("an_episode_search_ends_with_its_own_result_only", async () => {
  open(wanted(), {
    [`POST /api/v1/library/episodes/${EPISODE}/search`]: { status: 202, body: { conflict: false } },
  });
  const button = `episode-${EPISODE}-auto-search`;
  await click(button);
  await waitFor(() => expect(byId(button)).toBeDisabled());
  await screen.findByText("Searching for S1E1...");
  Events.emit("indexers.item_search_finished", { ...result, season_number: 1 });
  expect(byId(button)).toBeDisabled();
  Events.emit("indexers.item_search_finished", { ...result, episode_id: EPISODE });
  expect(
    await screen.findByText("Search completed but no suitable releases found for S1E1"),
  ).toBeInTheDocument();
  expect(byId(button)).toBeEnabled();
});

// Deleting the item

test("the_delete_dialog_says_which_folders_go_and_which_stay", async () => {
  open(item(), {
    [`GET ${ITEM}/delete-preview`]: {
      body: {
        remove: ["/films/Harbor Lights (2020)"],
        keep: [
          {
            path: "/films/Shared",
            holds: [
              { name: "other.mkv", unreadable: false },
              { name: "locked", unreadable: true },
            ],
          },
        ],
        loose_files: 2,
      },
    },
  });
  await click("delete-media-button");
  const dialog = await screen.findByRole("dialog", { name: "Delete Harbor Lights?" });
  expect(await within(dialog).findByText("/films/Harbor Lights (2020)")).toBeInTheDocument();
  expect(
    within(dialog).getByText(
      "Keeps /films/Shared: it also holds other media (other.mkv and others). Only this item's files are removed there.",
    ),
  ).toBeInTheDocument();
  expect(
    within(dialog).getByText("Also deletes 2 files outside these folders."),
  ).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("radio", { name: /Remove from library/i }));
  expect(byId("delete-preview")).toBeNull();
});

test("the_file_details_link_to_the_stream", async () => {
  const { sent } = open(item(), {
    [`GET /api/v1/library/files/${FILE}/details`]: { body: { size: 1, path: "/films/a.mkv" } },
    "POST /api/v1/streaming/stream-link": { body: { url: "/stream/t/a.mkv" } },
  });
  await click(`file-details-open-${FILE}`);
  await waitFor(() =>
    expect(byId("file-details-stream-link")?.getAttribute("href")).toMatch(/\/stream\/t\/a\.mkv$/),
  );
  expect(sent("POST", "/api/v1/streaming/stream-link")[0]?.body).toEqual({ media_file_id: FILE });
});

test("player_off_offers_no_transcodes", async () => {
  const { sent } = open(item(), {
    "GET /api/v1/shell/flags": { body: { player_enabled: false, import_lists_enabled: true } },
  });
  await waitFor(() => expect(byId(`stream-link-${FILE}`)).toBeInTheDocument());
  await waitFor(() => expect(byId(`pre-transcode-${FILE}-720p`)).toBeNull());
  expect(sent("POST", `/api/v1/streaming/files/${FILE}/transcodes`)).toHaveLength(0);
});
