import type { Progress } from "./queries";

/** `Playback.NextEpisode`: thresholds and the order of its rules. */
const WATCHED_THRESHOLD = 90;
const MIN_POSITION_SECONDS = 120;
const MIN_COMPLETION_PERCENTAGE = 10;

export type NextState = "continue" | "next" | "start";

/** A progress body with no row behind it is all zeros and has no `last_watched_at`. */
const hasRow = (p: Progress | undefined): p is Progress =>
  !!p && (!!p.last_watched_at || p.position_seconds > 0 || !!p.watched || p.completion_percentage > 0);

/**
 * `NextEpisode.determine/3` over the episodes with a file, in season and
 * episode order: a resume point wins, else the first unwatched one (`start`
 * when the show has no history at all). `null` is `:all_watched`.
 */
export function determineNext<E extends { id: string }>(
  episodes: E[],
  progress: (id: string) => Progress | undefined,
): { episode: E; state: NextState } | null {
  const resuming = episodes.find((e) => {
    const p = progress(e.id);
    return (
      hasRow(p) &&
      !p.watched &&
      p.completion_percentage < WATCHED_THRESHOLD &&
      (p.position_seconds >= MIN_POSITION_SECONDS || p.completion_percentage >= MIN_COMPLETION_PERCENTAGE)
    );
  });
  if (resuming) return { episode: resuming, state: "continue" };
  const unwatched = episodes.find((e) => !progress(e.id)?.watched);
  if (!unwatched) return null;
  return { episode: unwatched, state: episodes.some((e) => hasRow(progress(e.id))) ? "next" : "start" };
}
