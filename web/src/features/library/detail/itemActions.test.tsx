import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { clearFlash } from "../../../components/Flash";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../../test/app";

const ID = "00000000-0000-4000-8000-00000000c001";
const FILE = "00000000-0000-4000-8000-00000000f001";
const ITEM = `/api/v1/library/items/${ID}`;
const ACTIONS = `/api/v1/metadata/items/${ID}`;

/** The live event stream; `emit` delivers one event as the server sends it. */
class Events extends EventTarget {
  static last: Events | null = null;
  constructor() {
    super();
    Events.last = this;
  }
  close() {}
  static emit(topic: string, payload: unknown) {
    act(() => {
      Events.last?.dispatchEvent(
        new MessageEvent(topic, { data: JSON.stringify({ topic, payload }) }),
      );
    });
  }
}

beforeEach(() => vi.stubGlobal("EventSource", Events));
afterEach(() => {
  vi.unstubAllGlobals();
  clearFlash("info");
  clearFlash("error");
});

const file = (over: Record<string, unknown> = {}) => ({
  id: FILE,
  path: "Harbor Lights/Harbor.Lights.1080p.mkv",
  size: 1024 ** 3,
  resolution: "1080p",
  codec: "h264",
  audio_codec: "aac",
  audio_tracks: [],
  extra_kind: null,
  extra_source: null,
  ...over,
});

const item = (over: Record<string, unknown> = {}) => ({
  id: ID,
  type: "movie",
  title: "Harbor Lights",
  original_title: null,
  year: 2020,
  category: "movie",
  category_override: false,
  monitored: true,
  monitor_new_seasons: "all",
  overview: null,
  genres: [],
  cast: [],
  crew: [],
  videos: [],
  files: [file()],
  availability: { state: "available", monitored: true },
  target_library: { name: "Films", reason: "type_default" },
  default_download_audio_language: "original",
  metadata_source: "tmdb",
  metadata_source_pinned: false,
  seasons: [],
  inserted_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
  ...over,
});

const show = (over: Record<string, unknown> = {}) =>
  item({
    type: "tv_show",
    category: "tv_show",
    files: [],
    metadata_source: "tvdb",
    seasons: [
      {
        season_number: 1,
        available: 1,
        total: 1,
        size: 10,
        episodes: [
          {
            id: "00000000-0000-4000-8000-00000000e001",
            season_number: 1,
            episode_number: 1,
            title: "Pilot",
            air_date: "2020-01-01",
            monitored: true,
            status: "downloaded",
            files: [file()],
          },
        ],
      },
    ],
    ...over,
  });

function open(body: unknown, extra = {}, role: "admin" | "readonly" = "admin") {
  const calls = stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user(role) },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 1 } },
    [`GET ${ITEM}`]: { body },
    ...extra,
  } as Parameters<typeof stubApi>[0]);
  renderApp(`/movies/${ID}`);
  const sent = (method: string, path: string) =>
    calls.filter((c) => c.method === method && c.path === path);
  return { sent };
}

const finished = (action: string, outcome: unknown, season: number | null = null) =>
  Events.emit("metadata.item_action_finished", { media_item_id: ID, action, season, outcome });

test("refresh_waits_for_the_outcome_event", async () => {
  const { sent } = open(item(), { [`POST ${ACTIONS}/refresh`]: { status: 202 } });
  const button = await screen.findByRole("button", { name: "Refresh metadata" });
  fireEvent.click(button);
  await waitFor(() => expect(sent("POST", `${ACTIONS}/refresh`)).toHaveLength(1));
  expect(button).toBeDisabled();
  Events.emit("metadata.item_action_finished", {
    media_item_id: "another",
    action: "refresh",
    outcome: { result: "failed", reason: "x" },
  });
  expect(button).toBeDisabled();
  finished("refresh", { result: "refreshed", ambiguous: false });
  expect(await screen.findByText("Metadata refreshed")).toBeInTheDocument();
  expect(button).toBeEnabled();

  fireEvent.click(button);
  finished("refresh", { result: "failed", reason: "missing_provider_id" });
  expect(
    await screen.findByText("Cannot refresh: Missing provider ID (TMDB/TVDB)"),
  ).toBeInTheDocument();
});

test("a_library_on_another_provider_opens_fix_match", async () => {
  open(show(), { [`POST ${ACTIONS}/refresh`]: { status: 202 } });
  fireEvent.click(await screen.findByRole("button", { name: "Refresh metadata" }));
  finished("refresh", { result: "reidentify", provider: "tmdb" });
  expect(await screen.findByRole("dialog", { name: "Fix match" })).toBeInTheDocument();
});

test("rescan_reports_what_it_did_for_a_show_and_for_one_season", async () => {
  const { sent } = open(show(), { [`POST ${ACTIONS}/rescan`]: { status: 202 } });
  fireEvent.click(await screen.findByRole("button", { name: "Re-scan files" }));
  await waitFor(() => expect(sent("POST", `${ACTIONS}/rescan`)[0]?.body).toEqual({ season: null }));
  finished("rescan", {
    result: "rescanned",
    found: 2,
    trashed: 1,
    staged: 0,
    refreshed: 3,
    errors: 0,
  });
  expect(
    await screen.findByText(
      "Re-scan complete! Found 2 new files, moved 1 file to trash, refreshed metadata for 3 files",
    ),
  ).toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "Re-scan" }));
  await waitFor(() => expect(sent("POST", `${ACTIONS}/rescan`)[1]?.body).toEqual({ season: 1 }));
  finished("rescan", { result: "failed", reason: "no_files_on_disk" }, 1);
  expect(await screen.findByText(/folders were found on disk/)).toBeInTheDocument();
});

test("a_rejected_action_leaves_the_buttons_usable", async () => {
  open(item(), {
    [`POST ${ACTIONS}/refresh`]: {
      status: 409,
      body: { error: { code: "already_running", message: "" } },
    },
  });
  const button = await screen.findByRole("button", { name: "Refresh metadata" });
  fireEvent.click(button);
  expect(
    await screen.findByText("This item is already being refreshed or re-scanned"),
  ).toBeInTheDocument();
  expect(button).toBeEnabled();
});

test("rename_starts_with_every_change_and_sends_the_picked_files", async () => {
  const row = (n: number, season: number, changed = true) => ({
    file_id: `f${n}`,
    season_number: season,
    current_filename: `old ${n}.mkv`,
    proposed_filename: `new ${n}.mkv`,
    changed,
  });
  const { sent } = open(show(), {
    [`GET ${ITEM}/rename`]: {
      body: { files: [row(1, 1), row(2, 1), row(3, 1, false), row(4, 2, false)] },
    },
    [`POST ${ITEM}/rename`]: { body: { renamed: 1, failed: 0 } },
  });
  fireEvent.click(await screen.findByRole("button", { name: "Rename files" }));
  const dialog = await screen.findByRole("dialog", { name: "Rename Files" });
  expect(await within(dialog).findByText(/2 of 2 selected/)).toHaveTextContent("1 unchanged");
  expect(within(dialog).getByText("1 file already matches")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("checkbox", { name: /old 2.mkv/ }));
  expect(within(dialog).getByText("1 selected")).toBeInTheDocument();
  fireEvent.click(within(dialog).getByRole("button", { name: "Rename" }));
  expect(await screen.findByText("Successfully renamed 1 file")).toBeInTheDocument();
  expect(sent("POST", `${ITEM}/rename`)[0]?.body).toEqual({ file_ids: ["f1"] });
  expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
});

test("move_previews_each_library_and_names_refusals", async () => {
  const batch = "/api/v1/library/items/batch/move";
  const { sent } = open(item(), {
    [`POST ${batch}/targets`]: {
      body: {
        libraries: [
          { id: "a", name: "Films A" },
          { id: "b", name: "Films B" },
        ],
      },
    },
    [`POST ${batch}/preview`]: {
      body: { files: 1, bytes: 1024, hardlinked: 1, copied: 0, skipped: 0, examples: [] },
    },
    [`POST ${batch}`]: {
      body: {
        library: "Films B",
        moving: 0,
        refusals: [{ reason: "import_in_progress", count: 1 }],
      },
    },
  });
  fireEvent.click(await screen.findByRole("button", { name: "Move to library" }));
  const dialog = await screen.findByRole("dialog", { name: "Move to library" });
  expect(await within(dialog).findByText("1 hardlinked, 0 copied")).toBeInTheDocument();
  fireEvent.change(within(dialog).getByLabelText("Library"), { target: { value: "b" } });
  await waitFor(() => expect(sent("POST", `${batch}/preview`)).toHaveLength(2));
  fireEvent.click(within(dialog).getByRole("button", { name: "Move" }));
  expect(
    await screen.findByText("1 item was not moved: an import is still running."),
  ).toBeInTheDocument();
  expect(sent("POST", batch)[0]?.body).toEqual({ ids: [ID], library_path_id: "b" });
});

test("a_file_menu_classifies_prefers_and_sends_to_review", async () => {
  const path = `/api/v1/library/files/${FILE}`;
  const extra = "00000000-0000-4000-8000-00000000f002";
  const { sent } = open(
    item({ files: [file(), file({ id: extra, extra_kind: "trailer", extra_source: "name" })] }),
    {
      [`POST ${path}/preferred`]: { status: 204 },
      [`PUT ${path}/extra`]: { status: 204 },
      [`PUT /api/v1/library/files/${extra}/extra`]: { status: 204 },
      [`POST ${path}/review`]: {
        status: 409,
        body: { error: { code: "no_library_path", message: "" } },
      },
      [`GET ${path}/details`]: {
        body: {
          id: FILE,
          path: "/films/Harbor Lights/Harbor.Lights.1080p.mkv",
          size: 1024 ** 3,
          bitrate: 8_123_456,
          origin: { title: "Harbor.Lights.2020", added_outside: true },
        },
      },
    },
  );
  const click = (name: string) => {
    const button = document.getElementById(name);
    expect(button).not.toBeNull();
    fireEvent.click(button as HTMLElement);
  };
  await screen.findByText("Media Files");
  click(`mark-preferred-${FILE}`);
  expect(await screen.findByText("Marked as preferred version")).toBeInTheDocument();
  click(`demote-${FILE}`);
  await waitFor(() => expect(sent("PUT", `${path}/extra`)[0]?.body).toEqual({ extra: true }));
  click(`promote-${extra}`);
  await waitFor(() =>
    expect(sent("PUT", `/api/v1/library/files/${extra}/extra`)[0]?.body).toEqual({ extra: false }),
  );
  expect(document.getElementById(`not-this-item-${FILE}`)).toHaveTextContent("Not this movie");
  click(`not-this-item-${FILE}`);
  expect(await screen.findByText(/predates library paths/)).toBeInTheDocument();
  click(`file-details-open-${FILE}`);
  const dialog = await screen.findByRole("dialog", { name: "Media File Details" });
  expect(
    await within(dialog).findByText("/films/Harbor Lights/Harbor.Lights.1080p.mkv"),
  ).toBeInTheDocument();
  expect(within(dialog).getByText("8.12 Mbps")).toBeInTheDocument();
  expect(within(dialog).getByText("Added outside Mydia")).toBeInTheDocument();
});

test("skip_segments_show_per_season_and_can_be_reanalyzed", async () => {
  const again = `${ITEM}/seasons/1/segments`;
  const { sent } = open(show(), {
    [`GET ${ITEM}/segments`]: {
      body: {
        enabled: true,
        available: true,
        seasons: [
          {
            season_number: 1,
            state: "partial",
            files: 8,
            intro: { start_ms: 61_000, end_ms: 95_500, files: 8 },
            credits: { start_ms: 1_200_000, end_ms: 1_260_000, files: 5 },
            sources: ["chapters"],
          },
        ],
      },
    },
    [`POST ${again}`]: { status: 202 },
  });
  expect(await screen.findByText("Intro 1:01 to 1:35")).toBeInTheDocument();
  expect(screen.getByText("Credits 20:00 to 21:00 (5 of 8)")).toBeInTheDocument();
  expect(screen.getByText("Partial")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Re-analyze" }));
  expect(await screen.findByText("Season 1 queued for segment re-analysis")).toBeInTheDocument();
  expect(sent("POST", again)).toHaveLength(1);
});

test("an_oversized_season_suggests_dvd_order_and_refusals_change_nothing", async () => {
  const uri = `${ACTIONS}/season-order`;
  const { sent } = open(show(), {
    [`GET ${uri}`]: {
      body: { current: "official", available: ["official", "dvd"], suggestion: [51, 51, 16] },
    },
    [`PUT ${uri}`]: { body: { result: "refused", reason: "incomplete_ordering", missing: 4 } },
  });
  expect(await screen.findByText(/three seasons of 51, 51 and 16/)).toBeInTheDocument();
  expect(screen.getByLabelText("Episode ordering")).toHaveValue("official");
  fireEvent.click(screen.getByRole("button", { name: "Use DVD ordering" }));
  expect(
    await screen.findByText(
      "TVDB's DVD order is missing 4 of this show's episodes, so nothing was changed.",
    ),
  ).toBeInTheDocument();
  expect(sent("PUT", uri)[0]?.body).toEqual({ order: "dvd" });
});

test("a_readonly_user_gets_no_item_actions", async () => {
  open(show(), {}, "readonly");
  await screen.findByRole("heading", { level: 1, name: "Harbor Lights" });
  for (const name of [
    "Refresh metadata",
    "Re-scan files",
    "Rename files",
    "Move to library",
    "Re-scan",
  ]) {
    expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
  }
});
