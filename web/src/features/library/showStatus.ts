import type { components } from "../../api/schema";

/** `ShowStatus.normalize/1`: TMDB and TVDB's words for the same four states. */
export const SHOW_STATUS: Record<string, components["schemas"]["ShowStatus"]> = {
  "Returning Series": "continuing",
  Continuing: "continuing",
  Ended: "ended",
  Canceled: "canceled",
  Cancelled: "canceled",
  "In Production": "upcoming",
  Planned: "upcoming",
  Pilot: "upcoming",
  Upcoming: "upcoming",
};
