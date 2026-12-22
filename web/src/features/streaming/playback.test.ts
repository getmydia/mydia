import { expect, test } from "vitest";
import { pickCandidate, progressBody, resumePosition, shouldSaveProgress } from "./playback";

const candidate = (strategy: "DIRECT_PLAY" | "REMUX" | "HLS_COPY" | "TRANSCODE", mime: string) => ({
  strategy,
  mime,
  container: "mp4",
});

test("picks_first_playable_candidate", async () => {
  const tried: string[] = [];
  const supported = async (mime: string) => {
    tried.push(mime);
    return mime.includes("avc1");
  };
  const list = [
    candidate("DIRECT_PLAY", 'video/mp4; codecs="hvc1.1.6.L120.B0"'),
    candidate("REMUX", 'video/mp4; codecs="avc1.640028, mp4a.40.2"'),
    candidate("TRANSCODE", 'video/mp4; codecs="avc1.640028"'),
  ];
  expect((await pickCandidate(list, supported))?.strategy).toBe("REMUX");
  expect(tried).toHaveLength(2);
  // TRANSCODE is always taken, unprobed; an empty list has nothing.
  expect((await pickCandidate([candidate("TRANSCODE", "x")], async () => false))?.strategy).toBe(
    "TRANSCODE",
  );
  expect(await pickCandidate([candidate("DIRECT_PLAY", "x")], async () => false)).toBeNull();
  expect(await pickCandidate([], async () => true)).toBeNull();
});

test("resume_position_from_progress", () => {
  expect(resumePosition(120, 600)).toBe(120);
  expect(resumePosition(0, 600)).toBe(0);
  expect(resumePosition(undefined, 600)).toBe(0);
  // At or beyond the end (a finished play) starts over.
  expect(resumePosition(600, 600)).toBe(0);
  expect(resumePosition(900, 600)).toBe(0);
  expect(resumePosition(30, Number.NaN)).toBe(0);
});

test("progress_is_saved_when_moved_a_second_and_floored", () => {
  expect(shouldSaveProgress(10.5, 10)).toBe(false);
  expect(shouldSaveProgress(11, 10)).toBe(true);
  expect(progressBody(61.9, 600.4)).toEqual({ position_seconds: 61, duration_seconds: 600 });
});
