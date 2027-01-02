import type { Role } from "../../app/auth";

export type StepId = "look" | "library" | "quality" | "home" | "player";

/**
 * The steps a person gets, in order. A `null` status could not be read: the
 * step that depends on it is left out instead of blocking the flow.
 */
export function stepsFor({
  role,
  libraryCount,
  qualityAnswered,
  playerEnabled,
}: {
  role: Role;
  libraryCount: number | null;
  /** Whether the quality guide was used already. */
  qualityAnswered: boolean | null;
  playerEnabled: boolean | null;
}): StepId[] {
  return [
    "look",
    ...(role === "admin" && libraryCount === 0 ? (["library"] as const) : []),
    ...(role === "admin" && qualityAnswered === false ? (["quality"] as const) : []),
    "home",
    ...(playerEnabled ? (["player"] as const) : []),
  ];
}

/** The step the address asks for, or the first when it is unknown or not in the list. */
export function openStep(steps: StepId[], wanted: unknown): StepId {
  return steps.find((s) => s === wanted) ?? "look";
}
