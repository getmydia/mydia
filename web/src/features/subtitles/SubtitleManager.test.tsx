import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const MOVIE = "00000000-0000-4000-8000-00000000c001";
const FILE = "00000000-0000-4000-8000-00000000f001";
const EXTERNAL_ID = "00000000-0000-4000-8000-00000000s001";

const file = {
  id: FILE,
  path: "/media/movies/Film (2020)/Film.2020.1080p.mkv",
  relative_path: "Film (2020)/Film.2020.1080p.mkv",
  size: 3_100_000_000,
  resolution: "1080p",
  codec: "h264",
  hdr_format: null,
  audio_codec: "aac",
  audio_tracks: [],
  extra_kind: null,
};

const DETAIL = {
  id: MOVIE,
  type: "movie",
  title: "Film",
  original_title: null,
  year: 2020,
  release_date: "2020-01-05",
  first_air_date: null,
  runtime: 120,
  vote_average: 8,
  status: "Released",
  content_rating: "PG",
  category: "movie",
  category_override: false,
  monitored: true,
  monitor_new_seasons: null,
  overview: "A film.",
  genres: ["Drama"],
  poster_path: "/p.jpg",
  backdrop_path: "/b.jpg",
  tmdb_id: 1,
  tvdb_id: null,
  imdb_id: "tt1",
  cast: [],
  crew: [],
  videos: [],
  files: [file],
  availability: { state: "downloaded", monitored: true },
  seasons: [],
  inserted_at: "2026-01-01T00:00:00Z",
  updated_at: "2026-01-01T00:00:00Z",
};

const embedded = {
  track_id: 1,
  language: "en",
  title: "English",
  format: "srt",
  forced: false,
  hearing_impaired: false,
  embedded: true,
  deliverable: true,
  origin: "embedded",
};

const provider = {
  track_id: EXTERNAL_ID,
  language: "es",
  title: "Spanish",
  format: "srt",
  forced: false,
  hearing_impaired: false,
  embedded: false,
  deliverable: true,
  origin: "provider",
};

function base(extra: Record<string, unknown> = {}, role: "admin" | "readonly" = "admin") {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user(role) },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 0 } },
    [`GET /api/v1/library/items/${MOVIE}`]: { body: DETAIL },
    [`GET /api/v1/playback/movie/${MOVIE}`]: {
      body: {
        position_seconds: 0,
        duration_seconds: null,
        completion_percentage: 0,
        watched: false,
      },
    },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

const tracksPath = `GET /api/v1/subtitles/files/${FILE}/tracks`;

async function openManage() {
  await screen.findByRole("heading", { level: 1, name: "Film" });
  fireEvent.click(document.getElementById(`subtitle-open-file-${FILE}`)!);
  return screen.findByRole("dialog", { name: "Subtitles" });
}

test("subtitle_badges_and_manage_modal_adjust_tracks", async () => {
  const tracks = [{ ...embedded, resync_state: "low_confidence" }, provider];
  const calls = stubApi(
    base({
      [tracksPath]: { body: { data: tracks } },
      "PUT /api/v1/subtitles/offset": (call: Call) => {
        const body = call.body as { track_ref: string; offset_ms: number };
        return { body: { track_ref: body.track_ref, offset_ms: body.offset_ms } };
      },
      "POST /api/v1/subtitles/resync": { status: 202, body: { job_id: 1, conflict: false } },
      "POST /api/v1/subtitles/rescan": { body: { adopted: 1, reaped: 2, skipped: 0, errors: [] } },
      [`DELETE /api/v1/subtitles/${EXTERNAL_ID}`]: { status: 204 },
    }),
  );
  renderApp(`/movies/${MOVIE}`);
  const badges = await waitFor(() => {
    const el = document.getElementById(`subtitle-badges-${FILE}`);
    expect(el).not.toBeNull();
    return el as HTMLElement;
  });
  expect(within(badges).getByText("EN")).toBeInTheDocument();
  expect(within(badges).getByText("ES")).toBeInTheDocument();
  // A declined resync marks the language badge with the Elixir message as its title.
  const en = badges.querySelector('[data-subtitle-code="en"]')!;
  expect(en).toHaveAttribute("data-subtitle-sync", "declined");
  expect(en).toHaveAttribute("title", "Could not match the audio confidently");

  const modal = await openManage();
  expect(within(modal).getByText("Film.2020.1080p.mkv")).toBeInTheDocument();
  expect(within(modal).getByText("Embedded")).toBeInTheDocument();
  expect(within(modal).getByText("Downloaded")).toBeInTheDocument();
  expect(document.getElementById("subtitle-manage-search")).toBeInTheDocument();
  expect(document.getElementById("subtitle-manage-upload")).toBeInTheDocument();
  expect(document.getElementById("subtitle-manage-rescan")).toBeInTheDocument();
  // Delete is offered only for the external track.
  expect(document.getElementById(`delete-subtitle-${FILE}-1`)).toBeNull();
  const del = document.getElementById(`delete-subtitle-${FILE}-${EXTERNAL_ID}`)!;

  // The offset stepper stores a 100 ms nudge.
  const form = document.getElementById(`subtitle-offset-form-${FILE}-1`)!;
  fireEvent.click(within(form).getByTitle("Show subtitles 100 ms later"));
  await waitFor(() =>
    expect(
      calls.find((c) => c.method === "PUT" && c.path === "/api/v1/subtitles/offset")?.body,
    ).toEqual({ media_file_id: FILE, track_ref: "1", offset_ms: 100 }),
  );
  await waitFor(() =>
    expect(form.querySelector<HTMLInputElement>('input[name="offset_ms"]')!.value).toBe("100"),
  );

  // Typing an offset and leaving the field stores it too.
  const input = form.querySelector<HTMLInputElement>('input[name="offset_ms"]')!;
  fireEvent.change(input, { target: { value: "250" } });
  fireEvent.blur(input);
  await waitFor(() =>
    expect(calls.filter((c) => c.path === "/api/v1/subtitles/offset").at(-1)?.body).toEqual({
      media_file_id: FILE,
      track_ref: "1",
      offset_ms: 250,
    }),
  );

  fireEvent.click(document.getElementById(`resync-subtitle-${FILE}-1`)!);
  await waitFor(() =>
    expect(calls.find((c) => c.path === "/api/v1/subtitles/resync")?.body).toEqual({
      media_file_id: FILE,
      track_ref: "1",
    }),
  );
  expect(
    await screen.findByText("Re-syncing this subtitle in the background."),
  ).toBeInTheDocument();

  fireEvent.click(document.getElementById("subtitle-manage-rescan")!);
  await waitFor(() => expect(calls.some((c) => c.path === "/api/v1/subtitles/rescan")).toBe(true));
  expect(await screen.findByText("Rescan complete: 1 adopted, 2 removed")).toBeInTheDocument();

  const confirm = vi.spyOn(window, "confirm").mockReturnValue(true);
  fireEvent.click(del);
  expect(confirm).toHaveBeenCalledWith("Delete this subtitle file?");
  await waitFor(() =>
    expect(
      calls.some((c) => c.method === "DELETE" && c.path === `/api/v1/subtitles/${EXTERNAL_ID}`),
    ).toBe(true),
  );
  expect(await screen.findByText("Subtitle deleted successfully")).toBeInTheDocument();
  confirm.mockRestore();
});

test("subtitle_search_selects_languages_and_downloads_a_result", async () => {
  const result = {
    token: "tok-1",
    language: "en",
    release_name: "Film.2020.1080p.BluRay.srt",
    format: "srt",
    rating: 8.5,
    download_count: 1200,
    hearing_impaired: true,
    hash_match: true,
    score: 100,
    provider_name: "OpenSubtitles",
  };
  const downloaded = {
    ...provider,
    track_id: "00000000-0000-4000-8000-00000000s002",
    language: "en",
    title: "English",
    origin: "provider",
    embedded: false,
  };
  const calls = stubApi(
    base({
      [tracksPath]: [{ body: { data: [embedded] } }, { body: { data: [embedded, downloaded] } }],
      "POST /api/v1/subtitles/search": {
        body: {
          results: [result],
          providers: [
            { name: "OpenSubtitles", quota_remaining: null, quota_total: null, error: null },
          ],
        },
      },
      "POST /api/v1/subtitles/download": { status: 201, body: downloaded },
    }),
  );
  renderApp(`/movies/${MOVIE}`);
  await openManage();
  fireEvent.click(document.getElementById("subtitle-manage-search")!);
  const searchModal = await screen.findByRole("dialog", { name: "Search Subtitles" });
  expect(within(searchModal).getByRole("checkbox", { name: "English" })).toBeChecked();
  const moreToggle = document.getElementById("subtitle-language-more-toggle")!;
  expect(moreToggle).toHaveTextContent("+44 more");
  for (const name of ["Albanian", "Bosnian", "Croatian", "Romanian", "Serbian"]) {
    expect(within(searchModal).getByRole("checkbox", { name })).not.toBeChecked();
  }
  fireEvent.click(within(searchModal).getByRole("checkbox", { name: "French" }));
  fireEvent.click(within(searchModal).getByRole("button", { name: "Search" }));
  await waitFor(() =>
    expect(calls.find((c) => c.path === "/api/v1/subtitles/search")?.body).toEqual({
      media_file_id: FILE,
      languages: ["en", "fr"],
    }),
  );

  expect(await within(searchModal).findByText("Film.2020.1080p.BluRay.srt")).toBeInTheDocument();
  expect(within(searchModal).getByText("OpenSubtitles")).toBeInTheDocument();
  expect(within(searchModal).getByText("Exact match")).toBeInTheDocument();
  expect(within(searchModal).getByText("HI")).toBeInTheDocument();
  expect(within(searchModal).getByText("Score 100")).toBeInTheDocument();
  expect(within(searchModal).getByText("★ 8.5/10")).toBeInTheDocument();
  expect(within(searchModal).getByText("1200 downloads")).toBeInTheDocument();

  fireEvent.click(document.getElementById("subtitle-download-0")!);
  await waitFor(() =>
    expect(calls.find((c) => c.path === "/api/v1/subtitles/download")?.body).toEqual({
      media_file_id: FILE,
      token: "tok-1",
    }),
  );
  expect(await screen.findByRole("dialog", { name: "Subtitles" })).toBeInTheDocument();
  expect(screen.getByText("Subtitle downloaded successfully")).toBeInTheDocument();
  expect(screen.queryByRole("dialog", { name: "Search Subtitles" })).toBeNull();
});

test("subtitle_search_errors_show_elixir_messages", async () => {
  stubApi(
    base({
      [tracksPath]: { body: { data: [embedded] } },
      "POST /api/v1/subtitles/search": {
        status: 422,
        body: {
          error: {
            code: "invalid",
            message: "This file has no hash or metadata IDs to search with",
          },
        },
      },
    }),
  );
  renderApp(`/movies/${MOVIE}`);
  await openManage();
  fireEvent.click(document.getElementById("subtitle-manage-search")!);
  const searchModal = await screen.findByRole("dialog", { name: "Search Subtitles" });
  fireEvent.click(within(searchModal).getByRole("button", { name: "Search" }));
  expect(await within(searchModal).findByText("Search failed")).toBeInTheDocument();
  expect(
    within(searchModal).getByText("This file has no hash or metadata IDs to search with."),
  ).toBeInTheDocument();
  expect(within(searchModal).getByRole("button", { name: "Retry" })).toBeInTheDocument();
});

test("subtitle_upload_encodes_the_file_and_returns_to_manage", async () => {
  const uploaded = {
    ...provider,
    track_id: "00000000-0000-4000-8000-00000000s003",
    language: "es",
    origin: "upload",
  };
  let uploadBody: unknown;
  const calls = stubApi(
    base({
      [tracksPath]: { body: { data: [embedded] } },
      "POST /api/v1/subtitles/upload": (call: Call) => {
        uploadBody = call.body;
        return { status: 201, body: uploaded };
      },
    }),
  );
  renderApp(`/movies/${MOVIE}`);
  await openManage();
  fireEvent.click(document.getElementById("subtitle-manage-upload")!);
  const uploadModal = await screen.findByRole("dialog", { name: "Upload a subtitle" });
  expect(uploadModal.querySelector('input[type="file"]')).toHaveAttribute(
    "accept",
    ".srt,.ass,.ssa,.vtt",
  );

  fireEvent.click(within(uploadModal).getByRole("button", { name: "Upload" }));
  expect(await within(uploadModal).findByText("Choose a file first")).toBeInTheDocument();

  fireEvent.change(within(uploadModal).getByLabelText("Language"), { target: { value: "es" } });
  fireEvent.click(within(uploadModal).getByRole("checkbox", { name: "Forced" }));
  fireEvent.click(within(uploadModal).getByRole("checkbox", { name: "Hearing impaired" }));
  const upload = new File(["1\n00:00:01,000 --> 00:00:02,000\nHello\n"], "custom.srt", {
    type: "application/x-subrip",
  });
  fireEvent.change(uploadModal.querySelector("#subtitle-upload-file")!, {
    target: { files: [upload] },
  });
  fireEvent.click(within(uploadModal).getByRole("button", { name: "Upload" }));
  await waitFor(() => expect(calls.some((c) => c.path === "/api/v1/subtitles/upload")).toBe(true));
  expect(uploadBody).toMatchObject({
    media_file_id: FILE,
    language: "es",
    forced: true,
    hearing_impaired: true,
  });
  const encoded = (uploadBody as { content_base64: string }).content_base64;
  expect(atob(encoded)).toContain("Hello");
  expect(await screen.findByRole("dialog", { name: "Subtitles" })).toBeInTheDocument();
  expect(screen.getByText("Subtitle uploaded")).toBeInTheDocument();
});

test("subtitle_manage_is_read_only_for_a_readonly_role", async () => {
  const tracks = [{ ...embedded, offset_ms: 250 }];
  stubApi(base({ [tracksPath]: { body: { data: tracks } } }, "readonly"));
  renderApp(`/movies/${MOVIE}`);
  const modal = await openManage();
  expect(within(modal).getByText("English")).toBeInTheDocument();
  expect(document.getElementById(`subtitle-offset-${FILE}-1`)).toHaveTextContent("Offset 250 ms");
  expect(document.getElementById("subtitle-manage-actions")).toBeNull();
  expect(document.getElementById(`subtitle-offset-form-${FILE}-1`)).toBeNull();
  expect(document.getElementById(`resync-subtitle-${FILE}-1`)).toBeNull();
  expect(document.getElementById(`delete-subtitle-${FILE}-1`)).toBeNull();
});

test("a_failed_track_list_is_not_shown_as_no_subtitles", async () => {
  stubApi(
    base({
      [tracksPath]: {
        status: 404,
        body: { error: { code: "not_found", message: "Media file not found" } },
      },
    }),
  );
  renderApp(`/movies/${MOVIE}`);
  const modal = await openManage();
  expect(await within(modal).findByRole("alert")).toHaveTextContent("Media file not found");
  expect(within(modal).queryByText("No subtitle tracks for this file yet.")).toBeNull();
});
