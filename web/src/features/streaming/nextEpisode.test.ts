import { expect, test } from "vitest";
import { determineNext } from "./nextEpisode";
import type { Progress } from "./queries";

const eps = [{ id: "a" }, { id: "b" }, { id: "c" }];
const row = (over: Partial<Progress>): Progress => ({
  position_seconds: 0,
  duration_seconds: 1000,
  completion_percentage: 0,
  watched: false,
  ...over,
});
const lookup = (rows: Record<string, Progress>) => (id: string) => rows[id];

test("next_episode_starts_at_the_first_without_history", () => {
  expect(determineNext(eps, lookup({}))).toEqual({ episode: eps[0], state: "start" });
  expect(determineNext(eps, lookup({ a: row({}) }))?.state).toBe("start");
});

test("next_episode_prefers_a_resume_point_then_the_first_unwatched", () => {
  const watched = row({ watched: true, completion_percentage: 100, position_seconds: 1000 });
  expect(determineNext(eps, lookup({ a: watched }))).toEqual({ episode: eps[1], state: "next" });
  const half = row({ position_seconds: 500, completion_percentage: 50 });
  expect(determineNext(eps, lookup({ a: watched, c: half }))).toEqual({ episode: eps[2], state: "continue" });
  // A few seconds of sampling is not a resume point.
  const sampled = row({ position_seconds: 5, completion_percentage: 0.5 });
  expect(determineNext(eps, lookup({ a: watched, c: sampled }))).toEqual({ episode: eps[1], state: "next" });
  expect(determineNext(eps, lookup({ a: watched, b: watched, c: watched }))).toBeNull();
});
