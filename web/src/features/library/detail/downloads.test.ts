import { expect, test } from "vitest";
import { grabStatus, type ItemDownload, summarize } from "./downloads";
import type { Episode } from "./model";

const download = (id: string, over: Partial<ItemDownload> = {}): ItemDownload => ({
  id,
  title: `Release ${id}`,
  status: "downloading",
  progress: 50,
  eta: 60,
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

const episode = (id: string, season: number, number: number, air_date: string | null) =>
  ({
    id,
    season_number: season,
    episode_number: number,
    air_date,
    files: [],
  }) as unknown as Episode;

const NOW = new Date("2026-06-10T12:00:00Z");
const EPISODES = [
  episode("s1e1", 1, 1, "2026-06-01"),
  episode("s1e2", 1, 2, "2026-06-10"),
  episode("s1e3", 1, 3, "2026-06-20"),
  episode("s1e4", 1, 4, null),
  episode("s2e1", 2, 1, "2026-06-01"),
];

test("nothing_is_summarized_without_an_active_download", () => {
  const over = ["seeding", "completed", "failed", "missing", "grabbing"];
  expect(
    summarize(
      over.map((status) => download(status, { status })),
      [],
      NOW,
    ),
  ).toBeNull();
});

test("progress_is_weighted_by_size_when_every_download_has_one", () => {
  const big = download("a", { size: 900, progress: 10 });
  expect(summarize([big, download("b", { progress: 100 })], [], NOW)?.progress).toBe(19);
  expect(summarize([big, download("b", { size: 0, progress: 100 })], [], NOW)?.progress).toBe(55);
});

test("a_state_and_an_eta_need_every_download", () => {
  const paused = download("a", { status: "paused", eta: 30 });
  const both = summarize([paused, download("b", { status: "paused", eta: 90 })], [], NOW);
  expect(both).toMatchObject({ state: "paused", eta: 90 });
  const mixed = summarize([paused, download("b", { eta: null })], [], NOW);
  expect(mixed).toMatchObject({ state: null, eta: null });
  expect(summarize([download("a")], [], NOW)?.state).toBeNull();
});

test("a_pack_covers_its_episodes_or_the_aired_ones_and_yields_to_a_direct_download", () => {
  const pack = download("pack", { season_pack: 1 });
  const aired = summarize([pack], EPISODES, NOW);
  expect([...(aired?.byEpisode.keys() ?? [])]).toEqual(["s1e1", "s1e2"]);

  const named = summarize([{ ...pack, episode_ids: ["s1e3"] }], EPISODES, NOW);
  expect([...(named?.byEpisode.keys() ?? [])]).toEqual(["s1e3"]);

  const direct = download("direct", { episode_id: "s1e2" });
  const both = summarize([direct, pack], EPISODES, NOW);
  expect(both?.byEpisode.get("s1e1")?.id).toBe("pack");
  expect(both?.byEpisode.get("s1e2")?.id).toBe("direct");
});

test("items_are_in_episode_order_with_packs_before_and_the_rest_last", () => {
  const items = summarize(
    [
      download("z"),
      download("late", { episode_id: "s2e1" }),
      download("second", { episode_id: "s1e2" }),
      download("a"),
      download("pack", { season_pack: 1 }),
    ],
    EPISODES,
    NOW,
  )?.items.map((i) => i.download.id);
  expect(items).toEqual(["pack", "second", "late", "a", "z"]);
});

test("a_grab_in_flight_comes_before_a_failed_one", () => {
  const failed = download("failed", { status: "failed", in_client: false });
  const inClient = download("client", { status: "failed" });
  expect(grabStatus([inClient])).toBeNull();
  expect(grabStatus([inClient, failed])?.id).toBe("failed");
  expect(grabStatus([failed, download("new", { status: "grabbing" })])?.id).toBe("new");
});
