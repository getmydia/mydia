import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";

afterEach(() => vi.unstubAllGlobals());

const FILE = "00000000-0000-4000-8000-00000000f001";
const JOB = "00000000-0000-4000-8000-00000000a001";

const session = {
  id: "00000000-0000-4000-8000-00000000b001",
  media_file_id: FILE,
  user: { id: "00000000-0000-4000-8000-000000000001", username: "alice" },
  title: "Paper Comets",
  episode: null,
  mode: "transcode",
  plan: {
    encode_video: true,
    encode_audio: false,
    hardware: "software",
    video_codec: "h264",
    audio_codec: "aac",
    bitrate: 4000,
  },
  progress: { position_seconds: 65, duration_seconds: 130 },
  started_at: "2026-12-15T10:00:00Z",
};
const job = {
  id: JOB,
  media_file_id: FILE,
  type: "download",
  title: "Low Orbit",
  resolution: "720p",
  status: "transcoding",
  progress: 0.5,
  file_size: 1_572_864,
  updated_at: "2026-12-15T10:00:00Z",
};

const play = {
  user: { id: "00000000-0000-4000-8000-000000000001", username: "alice" },
  title: "Harbor Lights - S02E07",
  poster_path: "/harbor.jpg",
  played_at: "2026-12-15T09:00:00Z",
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
    "GET /api/v1/streaming/dashboard": {
      body: { sessions: [session], jobs: [job], recent: [], plays: [play] },
    },
    "GET /api/v1/system/playback-stats": { body: { plays_per_day: days(30) } },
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
  await screen.findByText("Paper Comets");
  const now = document.getElementById("now-playing")!;
  expect(within(now).getByText("Paper Comets")).toBeInTheDocument();
  expect(within(now).getByText("alice")).toBeInTheDocument();
  expect(within(now).getByText("Transcode")).toBeInTheDocument();
  expect(within(now).getByText("4.0 Mbps")).toBeInTheDocument();
  expect(within(now).getByText("1:05")).toBeInTheDocument();

  const jobs = document.getElementById("background-transcodes")!;
  expect(within(jobs).getByText("Low Orbit")).toBeInTheDocument();
  expect(within(jobs).getByText("transcoding")).toBeInTheDocument();
  const recent = document.getElementById("recent-activity")!;
  expect(within(recent).getByText("Harbor Lights - S02E07")).toBeInTheDocument();
  expect(within(recent).getByText("alice")).toBeInTheDocument();
  expect(within(recent).getByAltText("Poster")).toHaveAttribute(
    "src",
    "https://image.tmdb.org/t/p/w92/harbor.jpg",
  );

  fireEvent.click(within(jobs).getByRole("button", { name: "Cancel transcode" }));
  expect(await screen.findByText("Transcode job cancelled")).toBeInTheDocument();
  await waitFor(() =>
    expect(
      calls.some((c) => c.method === "DELETE" && c.path === `/api/v1/streaming/jobs/${JOB}`),
    ).toBe(true),
  );
  expect(calls.find((c) => c.method === "DELETE")?.headers.get("x-mydia-csrf")).toBe("1");
});

test("renders_direct_and_remux_sessions", async () => {
  const direct = {
    ...session,
    id: "00000000-0000-4000-8000-00000000b002",
    title: "Glass Tides",
    mode: "direct",
    plan: null,
  };
  const remux = {
    ...session,
    id: "00000000-0000-4000-8000-00000000b003",
    title: "Low Orbit",
    mode: "remux",
    plan: { encode_video: false, encode_audio: false },
  };
  stubApi(
    routes({
      "GET /api/v1/streaming/dashboard": {
        body: { sessions: [direct, remux], jobs: [], recent: [], plays: [] },
      },
    }),
  );
  renderApp("/admin/dashboard");
  const now = await screen
    .findByText("Glass Tides")
    .then(() => document.getElementById("now-playing")!);
  expect(within(now).getByText("Glass Tides")).toBeInTheDocument();
  expect(within(now).getByText("Low Orbit")).toBeInTheDocument();
  expect(within(now).getByText("Direct Play")).toBeInTheDocument();
  expect(within(now).getByText("Remux")).toBeInTheDocument();
});

test("chart_has_one_bar_per_day", async () => {
  stubApi(routes());
  renderApp("/admin/dashboard");
  await waitFor(() => expect(screen.getAllByTestId("plays-bar")).toHaveLength(30));
  const plays = document.getElementById("plays")!;
  expect(within(plays).getByText("Episodes")).toBeInTheDocument();
  // The y axis ticks 0, the middle and the peak; the x axis labels at most five days.
  expect(within(document.getElementById("plays-chart-y-axis")!).getAllByText(/^\d+$/)).toHaveLength(
    3,
  );
  expect(document.getElementById("plays-chart-x-axis")!.children.length).toBeLessThanOrEqual(5);
  fireEvent.click(within(plays).getByRole("button", { name: "7d" }));
  await waitFor(() => expect(screen.getAllByTestId("plays-bar")).toHaveLength(7));
});

test("idle_dashboard_says_nobody_is_watching", async () => {
  stubApi(
    routes({
      "GET /api/v1/streaming/dashboard": {
        body: { sessions: [], jobs: [], recent: [], plays: [play] },
      },
    }),
  );
  renderApp("/admin/dashboard");
  expect(await screen.findByText(/Nobody is watching\. Last played/)).toBeInTheDocument();
  expect(document.getElementById("background-transcodes")).toBeNull();
});
