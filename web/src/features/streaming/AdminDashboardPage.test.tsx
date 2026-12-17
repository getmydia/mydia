import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const FILE = "00000000-0000-4000-8000-00000000f001";
const JOB = "00000000-0000-4000-8000-00000000a001";
const MOVIE = "00000000-0000-4000-8000-00000000c001";

const session = {
  id: "00000000-0000-4000-8000-00000000b001",
  media_file_id: FILE,
  user: { id: "00000000-0000-4000-8000-000000000001", username: "alice" },
  title: "The Matrix",
  episode: null,
  mode: "transcode",
  plan: { encode_video: true, encode_audio: false, hardware: "software", video_codec: "h264", audio_codec: "aac", bitrate: 4000 },
  progress: { position_seconds: 65, duration_seconds: 130 },
  started_at: "2026-12-15T10:00:00Z",
};
const job = {
  id: JOB,
  media_file_id: FILE,
  title: "Alien",
  resolution: "720p",
  status: "transcoding",
  progress: 0.5,
  file_size: 1_572_864,
  updated_at: "2026-12-15T10:00:00Z",
};

const days = (n: number) =>
  Array.from({ length: n }, (_, i) => {
    const d = new Date(Date.UTC(2026, 10, 16 + i)).toISOString().slice(0, 10);
    return { date: d, count: i % 3, movies: i % 2, episodes: i % 3 === 2 ? 2 : 0 };
  });

function routes(over: Record<string, unknown> = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/accounts/users": { body: [] },
    "GET /api/v1/streaming/dashboard": { body: { sessions: [session], jobs: [job], recent: [] } },
    "GET /api/v1/system/playback-stats": {
      body: {
        plays_per_day: days(30),
        recent_plays: [{ user_id: "00000000-0000-4000-8000-000000000001", resource_type: "media_item", resource_id: MOVIE, played_at: "2026-12-15T09:00:00Z" }],
      },
    },
    [`GET /api/v1/library/items/${MOVIE}`]: { body: { id: MOVIE, title: "Heat" } },
    ...over,
  } as Parameters<typeof stubApi>[0];
}

test("renders_sessions_and_cancels_job", async () => {
  const calls = stubApi(
    routes({
      [`DELETE /api/v1/streaming/jobs/${JOB}`]: { status: 204 },
    }),
  );
  renderApp("/admin/dashboard");
  const now = await screen.findByRole("region", { name: "Now Playing" });
  expect(await within(now).findByText("The Matrix")).toBeInTheDocument();
  expect(within(now).getByText("alice")).toBeInTheDocument();
  expect(within(now).getByText("Transcode")).toBeInTheDocument();
  expect(within(now).getByText("4.0 Mbps")).toBeInTheDocument();
  expect(within(now).getByText("1:05")).toBeInTheDocument();

  const jobs = await screen.findByRole("region", { name: /Background transcodes/ });
  expect(within(jobs).getByText("Alien")).toBeInTheDocument();
  expect(within(jobs).getByText("transcoding")).toBeInTheDocument();
  expect(await screen.findByText("Heat")).toBeInTheDocument();

  fireEvent.click(within(jobs).getByRole("button", { name: "Cancel transcode" }));
  expect(await screen.findByText("Transcode job cancelled")).toBeInTheDocument();
  await waitFor(() => expect(calls.some((c) => c.method === "DELETE" && c.path === `/api/v1/streaming/jobs/${JOB}`)).toBe(true));
  expect(calls.find((c) => c.method === "DELETE")?.headers.get("x-mydia-csrf")).toBe("1");
});

test("chart_has_one_bar_per_day", async () => {
  stubApi(routes());
  renderApp("/admin/dashboard");
  const plays = await screen.findByRole("region", { name: "Plays" });
  await waitFor(() => expect(within(plays).getAllByTestId("plays-bar")).toHaveLength(30));
  expect(within(plays).getByText("Episodes")).toBeInTheDocument();
  fireEvent.click(within(plays).getByRole("button", { name: "7d" }));
  await waitFor(() => expect(within(plays).getAllByTestId("plays-bar")).toHaveLength(7));
});

test("plays_chart_has_a_table_view", async () => {
  stubApi(routes());
  renderApp("/admin/dashboard");
  const plays = await screen.findByRole("region", { name: "Plays" });
  fireEvent.click(within(plays).getByRole("button", { name: "Table" }));
  const table = await within(plays).findByRole("table");
  expect(within(table).getByText("Date")).toBeInTheDocument();
  expect(within(table).getAllByRole("row")).toHaveLength(31);
  fireEvent.click(within(plays).getByRole("button", { name: "Chart" }));
  await waitFor(() => expect(within(plays).getAllByTestId("plays-bar")).toHaveLength(30));
});

test("idle_dashboard_says_nobody_is_watching", async () => {
  stubApi(routes({ "GET /api/v1/streaming/dashboard": { body: { sessions: [], jobs: [], recent: [] } } }));
  renderApp("/admin/dashboard");
  expect(await screen.findByText(/Nobody is watching\. Last played/)).toBeInTheDocument();
  expect(screen.queryByRole("region", { name: /Background transcodes/ })).not.toBeInTheDocument();
});
