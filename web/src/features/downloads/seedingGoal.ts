/** A download's progress toward its seeding goal as text (`MydiaWeb.SeedingComponents`). */
import type { SeedingGoal } from "./api";
import type { Translate } from "./format";

type Maybe<T> = T | null | undefined;

/**
 * Such as "0.42 / 1.0 · 1d / 3d". The tracker's requirement and the operator's
 * target are separate parts, the latter marked "target".
 */
export function chipText(t: Translate, goal: SeedingGoal): string {
  if (goal.met) {
    return t("Seeding goal met");
  }
  const parts = [];
  if (hasRequirement(goal)) {
    parts.push(progress(t, goal, goal.seeding_time, goal.required_ratio, goal.required_seed_time));
  } else if (goal.private) {
    parts.push(t("Private, kept seeding"));
  }
  if (hasTarget(goal)) {
    // The target counts only reported or observed seed time.
    const counted = goal.target_seeding_time;
    parts.push(
      t("target %{progress}", {
        progress: progress(t, goal, counted, goal.target_ratio, goal.target_seed_time),
      }),
    );
  }
  return parts.length > 0 ? parts.join(" · ") : t("Private, kept seeding");
}

/** The chip's tooltip. A row held only by the operator's target names the target. */
export function chipTitle(t: Translate, goal: SeedingGoal): string {
  if (!hasRequirement(goal) && !goal.private && hasTarget(goal)) {
    return goal.met
      ? t("The seeding target is met")
      : t("Kept in the download client until the seeding target is met");
  }
  const vars = { tracker: tracker(t, goal) };
  return goal.met
    ? t("%{tracker}'s seeding goal is met", vars)
    : t("Kept in the download client until %{tracker}'s seeding goal is met", vars);
}

/**
 * Names the goal and where the download stands, and says that removing it now
 * risks a hit-and-run. Null when no goal applies or it is met.
 */
export function removalWarning(t: Translate, goal: Maybe<SeedingGoal>): string | null {
  if (!goal || goal.met) {
    return null;
  }
  return [
    requirement(t, goal),
    targetRequirement(t, goal),
    standing(t, goal),
    t("Removing it now risks a hit-and-run."),
  ]
    .filter(Boolean)
    .join(" ");
}

const known = <T>(value: Maybe<T>): value is T => value !== null && value !== undefined;
const hasRequirement = (goal: SeedingGoal) =>
  known(goal.required_ratio) || known(goal.required_seed_time);
const hasTarget = (goal: SeedingGoal) => known(goal.target_ratio) || known(goal.target_seed_time);
const tracker = (t: Translate, goal: SeedingGoal) => goal.tracker || t("The tracker");

function progress(
  t: Translate,
  goal: SeedingGoal,
  seedingTime: Maybe<number>,
  ratio: Maybe<number>,
  seedTime: Maybe<number>,
): string {
  const parts = [];
  if (known(ratio)) {
    parts.push(`${reachedRatio(goal.ratio)} / ${requiredRatio(ratio)}`);
  }
  if (known(seedTime)) {
    parts.push(`${duration(t, seedingTime)} / ${duration(t, seedTime)}`);
  }
  return parts.join(" · ");
}

function requirement(t: Translate, goal: SeedingGoal): string | null {
  const { required_ratio: ratio, required_seed_time: seedTime } = goal;
  const name = { tracker: tracker(t, goal) };
  if (known(ratio) && known(seedTime)) {
    return t("%{tracker} requires a ratio of %{ratio} or %{time} of seeding.", {
      ...name,
      ratio: requiredRatio(ratio),
      time: duration(t, seedTime),
    });
  }
  if (known(ratio)) {
    return t("%{tracker} requires a ratio of %{ratio}.", { ...name, ratio: requiredRatio(ratio) });
  }
  if (known(seedTime)) {
    return t("%{tracker} requires %{time} of seeding.", { ...name, time: duration(t, seedTime) });
  }
  return goal.private || !hasTarget(goal)
    ? t("%{tracker} is a private tracker and its seeding rules are unknown.", name)
    : null;
}

function targetRequirement(t: Translate, goal: SeedingGoal): string | null {
  const { target_ratio: ratio, target_seed_time: seedTime } = goal;
  if (goal.target_met) {
    return null;
  }
  if (known(ratio) && known(seedTime)) {
    return t(
      "The seeding target of a ratio of %{ratio} or %{time} of seeding is not yet reached.",
      {
        ratio: requiredRatio(ratio),
        time: duration(t, seedTime),
      },
    );
  }
  if (known(ratio)) {
    return t("The seeding target of a ratio of %{ratio} is not yet reached.", {
      ratio: requiredRatio(ratio),
    });
  }
  return known(seedTime)
    ? t("The seeding target of %{time} of seeding is not yet reached.", {
        time: duration(t, seedTime),
      })
    : null;
}

function standing(t: Translate, goal: SeedingGoal): string {
  const ratio = reachedRatio(goal.ratio);
  const time = duration(t, goal.seeding_time);
  if (known(goal.ratio) && known(goal.seeding_time)) {
    return t("This download is at a ratio of %{ratio} after %{time} of seeding.", { ratio, time });
  }
  if (known(goal.ratio)) {
    return t("This download is at a ratio of %{ratio}.", { ratio });
  }
  if (known(goal.seeding_time)) {
    return t("This download has seeded for %{time}; its ratio is unknown.", { time });
  }
  return t("Mydia cannot read this download's ratio or seed time right now.");
}

/** Truncated, not rounded: an unmet 0.999 must not read as a reached 1.00. */
function reachedRatio(ratio: Maybe<number>): string {
  if (!known(ratio)) {
    return "?";
  }
  return ratio > 0 ? (Math.trunc(Number((ratio * 100).toFixed(6))) / 100).toFixed(2) : "0.00";
}

const requiredRatio = (ratio: number) =>
  Number.isInteger(ratio) ? ratio.toFixed(1) : String(ratio);

/** Leaves out empty parts and never rounds: "1h 30m", "1m 1s". */
function duration(t: Translate, seconds: Maybe<number>): string {
  if (!known(seconds)) {
    return "?";
  }
  const parts = [
    [Math.floor(seconds / 86_400), "%{count}d"],
    [Math.floor((seconds % 86_400) / 3600), "%{count}h"],
    [Math.floor((seconds % 3600) / 60), "%{count}m"],
    [seconds % 60, "%{count}s"],
  ] as const;
  const shown = parts.filter(([count]) => count > 0);
  return (shown.length > 0 ? shown : [[0, "%{count}s"] as const])
    .map(([count, label]) => t(label, { count }))
    .join(" ");
}
