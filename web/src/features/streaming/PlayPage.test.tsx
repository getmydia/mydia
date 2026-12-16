import { fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { BOOTSTRAP, renderApp, stubApi, user } from "../../test/app";
import { decodeHeader } from "./deviceProfile";

const hls = vi.hoisted(() => ({ instances: [] as { source?: string; destroyed: boolean }[] }));
vi.mock("hls.js", () => {
  class Hls {
    static isSupported = () => true;
    static Events = { ERROR: "hlsError" };
    static ErrorTypes = { NETWORK_ERROR: "networkError", MEDIA_ERROR: "mediaError" };
    state: { source?: string; destroyed: boolean } = { destroyed: false };
    constructor() {
      hls.instances.push(this.state);
    }
    loadSource(url: string) {
      this.state.source = url;
    }
    attachMedia() {}
    on() {}
    destroy() {
      this.state.destroyed = true;
    }
  }
  return { default: Hls };
});

const MOVIE = "00000000-0000-4000-8000-00000000c001";

let position = 0;
beforeEach(() => {
  position = 0;
  hls.instances.length = 0;
  vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
  Object.defineProperty(HTMLMediaElement.prototype, "currentTime", {
    configurable: true,
    get: () => position,
    set: (v: number) => {
      position = v;
    },
  });
});
afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const candidates = (strategies: string[]) => ({
  candidates: strategies.map((strategy) => ({ strategy, container: "mp4", mime: 'video/mp4; codecs="avc1.640028"' })),
  metadata: { duration: 600, preferred_audio_languages: [] },
});

function routes(strategies: string[], saved = { position_seconds: 0 }, extra = {}) {
  return {
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": { body: user("admin") },
    "GET /api/v1/library/counts": { body: { movies: 1, tv_shows: 0 } },
    [`GET /api/v1/playback/movie/${MOVIE}`]: {
      body: { duration_seconds: 600, completion_percentage: 0, watched: false, ...saved },
    },
    [`GET /api/v1/stream/movie/${MOVIE}/candidates`]: { body: candidates(strategies) },
    [`POST /api/v1/playback/movie/${MOVIE}`]: { body: {} },
    ...extra,
  } as Parameters<typeof stubApi>[0];
}

test("play_page_direct_plays_resumes_and_saves_progress", async () => {
  const calls = stubApi(routes(["DIRECT_PLAY", "TRANSCODE"], { position_seconds: 120 }));
  // The browser can decode what the server offered first.
  vi.stubGlobal("MediaSource", { isTypeSupported: () => true });
  renderApp(`/play/movie/${MOVIE}`);

  const video = await waitFor(() => {
    const v = document.querySelector<HTMLVideoElement>("#video-player")!;
    expect(v.getAttribute("src")).toBe(`/api/v1/stream/movie/${MOVIE}?strategy=DIRECT_PLAY`);
    return v;
  });
  // The candidates request carries this browser's profile.
  const request = calls.find((c) => c.path.endsWith("/candidates"))!;
  const profile = decodeHeader(request.headers.get("x-mydia-device-profile")!);
  expect(profile.containers).toContain("mp4");

  // Metadata arrives: it starts at the saved position and plays.
  fireEvent.canPlay(video);
  expect(position).toBe(120);
  expect(HTMLMediaElement.prototype.play).toHaveBeenCalled();

  // Pausing saves where it is.
  position = 150.8;
  fireEvent.pause(video);
  await waitFor(() => expect(calls.some((c) => c.method === "POST")).toBe(true));
  expect(calls.find((c) => c.method === "POST")!.body).toEqual({ position_seconds: 150, duration_seconds: 600 });
});

test("play_page_hls_strategy_starts_a_session_and_ends_it_on_leaving", async () => {
  const calls = stubApi(
    routes(["TRANSCODE"], { position_seconds: 0 }, {
      [`GET /api/v1/stream/movie/${MOVIE}`]: { body: { hls_url: "/api/v1/hls/sess1/index.m3u8?mode=transcode", duration: 600 } },
      "DELETE /api/v1/hls/sess1": { body: { status: "terminated" } },
    }),
  );
  const { router } = renderApp(`/play/movie/${MOVIE}`);
  await waitFor(() => expect(hls.instances[0]?.source).toBe("/api/v1/hls/sess1/index.m3u8?mode=transcode"));
  expect(calls.find((c) => c.path.includes("resolve=json"))!.path).toContain("strategy=TRANSCODE");

  vi.useFakeTimers({ toFake: ["setTimeout"] });
  await router.navigate({ to: "/" });
  expect(hls.instances[0]!.destroyed).toBe(true);
  vi.advanceTimersByTime(3_000);
  vi.useRealTimers();
  await waitFor(() => expect(calls.some((c) => c.method === "DELETE" && c.path === "/api/v1/hls/sess1")).toBe(true));
});

test("play_page_without_a_playable_candidate_says_so", async () => {
  stubApi(routes(["DIRECT_PLAY"]));
  vi.stubGlobal("MediaSource", { isTypeSupported: () => false });
  renderApp(`/play/movie/${MOVIE}`);
  expect(await screen.findByText("This video format is not supported by your browser.")).toBeInTheDocument();
});

test("play_page_unknown_type_is_not_found", async () => {
  stubApi(routes(["DIRECT_PLAY"]));
  renderApp(`/play/series/${MOVIE}`);
  expect(await screen.findByRole("heading", { name: "Page not found" })).toBeInTheDocument();
});
