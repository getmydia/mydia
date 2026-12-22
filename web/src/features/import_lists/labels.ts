import type { components } from "../../api/schema";
import { type Msgid, msgid } from "../../i18n";
import type { ImportListItemCounts, ItemFilter } from "./api";

type Vars = Record<string, string | number>;
export type Translate = {
  (msgid: string, vars?: Vars): string;
  pt(context: string, msgid: string, vars?: Vars): string;
  nt(singular: string, plural: string, n: number, vars?: Vars): string;
  npt(context: string, singular: string, plural: string, n: number, vars?: Vars): string;
};
type LibraryPath = components["schemas"]["LibraryPath"];

export const SOURCE_OPTIONS: { label: Msgid; value: string; group: boolean }[] = [
  { label: msgid("-- TMDB Preset Lists --"), value: "", group: true },
  { label: msgid("Trending"), value: "tmdb_trending", group: false },
  { label: msgid("Popular"), value: "tmdb_popular", group: false },
  { label: msgid("Upcoming (Movies)"), value: "tmdb_upcoming", group: false },
  { label: msgid("Now Playing (Movies)"), value: "tmdb_now_playing", group: false },
  { label: msgid("On The Air (TV)"), value: "tmdb_on_the_air", group: false },
  { label: msgid("Airing Today (TV)"), value: "tmdb_airing_today", group: false },
  { label: msgid("-- Custom Lists --"), value: "", group: true },
  { label: msgid("TMDB User List"), value: "tmdb_list", group: false },
  { label: msgid("Custom URL (JSON)"), value: "custom_url", group: false },
];

export const SYNC_INTERVAL_OPTIONS: { label: Msgid; value: number }[] = [
  { label: msgid("Every hour"), value: 60 },
  { label: msgid("Every 6 hours"), value: 360 },
  { label: msgid("Every 12 hours"), value: 720 },
  { label: msgid("Every 24 hours"), value: 1440 },
];

const MOVIE_ONLY_TYPES = ["tmdb_upcoming", "tmdb_now_playing"];
const TV_ONLY_TYPES = ["tmdb_on_the_air", "tmdb_airing_today"];

export function requiresConfig(listType: string): boolean {
  return listType === "tmdb_list" || listType === "custom_url";
}

export function compatibleMediaTypes(listType: string): string[] {
  if (MOVIE_ONLY_TYPES.includes(listType)) {
    return ["movie"];
  }
  if (TV_ONLY_TYPES.includes(listType)) {
    return ["tv_show"];
  }
  return ["movie", "tv_show"];
}

export function mediaTypeOptions(
  t: Translate,
  listType: string,
): { label: string; value: string }[] {
  if (listType === "") {
    return [
      { label: t("Movies"), value: "movie" },
      { label: t("TV Shows"), value: "tv_show" },
    ];
  }
  return compatibleMediaTypes(listType).map((value) => ({
    label: mediaTypeLabel(t, value),
    value,
  }));
}

export function isMediaType(value: string): value is "movie" | "tv_show" {
  return value === "movie" || value === "tv_show";
}

export function mediaTypeLabel(t: Translate, mediaType: string): string {
  if (mediaType === "movie") {
    return t("Movies");
  }
  if (mediaType === "tv_show") {
    return t("TV Shows");
  }
  return mediaType;
}

export function typeLabel(t: Translate, listType: string): string {
  switch (listType) {
    case "tmdb_trending":
      return t("TMDB Trending");
    case "tmdb_popular":
      return t("TMDB Popular");
    case "tmdb_upcoming":
      return t("TMDB Upcoming");
    case "tmdb_now_playing":
      return t("TMDB Now Playing");
    case "tmdb_on_the_air":
      return t("TMDB On The Air");
    case "tmdb_airing_today":
      return t("TMDB Airing Today");
    case "tmdb_list":
      return t("TMDB List");
    case "custom_url":
      return t("Custom URL");
    default:
      return t("Unknown");
  }
}

export function syncIntervalLabel(t: Translate, minutes: number): string {
  switch (minutes) {
    case 60:
      return t.nt("%{count} hour", "%{count} hours", 1);
    case 360:
      return t.nt("%{count} hour", "%{count} hours", 6);
    case 720:
      return t.nt("%{count} hour", "%{count} hours", 12);
    case 1440:
      return t.nt("%{count} hour", "%{count} hours", 24);
    default:
      return t("Unknown");
  }
}

export function configFieldLabel(t: Translate, listType: string): string {
  if (listType === "tmdb_list") {
    return t("TMDB List ID");
  }
  if (listType === "custom_url") {
    return t("Feed URL");
  }
  return "";
}

export function configFieldPlaceholder(t: Translate, listType: string): string | undefined {
  if (listType === "tmdb_list") {
    return t("e.g., 12345 or full URL");
  }
  if (listType === "custom_url") {
    return t("e.g., https://example.com/feed.json");
  }
  return undefined;
}

export function formatLastSynced(
  t: Translate,
  iso: string | null | undefined,
  now = Date.now(),
): string {
  if (!iso) {
    return t("Never");
  }
  const then = new Date(iso).getTime();
  if (!Number.isFinite(then)) {
    return t("Never");
  }
  const diff = Math.max(0, Math.floor((now - then) / 1000));
  if (diff < 60) {
    return t("Just now");
  }
  if (diff < 3600) {
    return t.nt("%{count} min ago", "%{count} min ago", Math.floor(diff / 60));
  }
  if (diff < 86400) {
    return t.nt("%{count} hour ago", "%{count} hours ago", Math.floor(diff / 3600));
  }
  return t.nt("%{count} day ago", "%{count} days ago", Math.floor(diff / 86400));
}

export function itemCountBadge(
  t: Translate,
  counts: ImportListItemCounts,
  autoAdd: boolean,
): string {
  const { total, pending, in_library } = counts;
  if (total > 0 && in_library === total) {
    return t.nt("%{count} item, all in library", "%{count} items, all in library", total);
  }
  if (pending > 0 && !autoAdd) {
    return t("%{to_add} to add / %{total} total", { to_add: pending, total });
  }
  return t.nt("%{count} item", "%{count} items", total);
}

export function libraryPathOptions(
  paths: LibraryPath[],
  mediaType: string,
  currentId: string | null | undefined,
): LibraryPath[] {
  const allowed =
    mediaType === "movie"
      ? ["movies", "mixed"]
      : mediaType === "tv_show"
        ? ["series", "mixed"]
        : null;
  return paths.filter((lp) => lp.id === currentId || allowed === null || allowed.includes(lp.type));
}

export function statusBadgeClass(status: string): string {
  switch (status) {
    case "pending":
      return "badge-warning";
    case "in_library":
      return "badge-success";
    case "failed":
      return "badge-error";
    default:
      return "badge-ghost";
  }
}

export function statusLabel(t: Translate, status: string): string {
  switch (status) {
    case "pending":
      return t("Pending");
    case "in_library":
      return t("In library");
    case "failed":
      return t("Failed");
    default:
      return status;
  }
}

export function statusExplanation(t: Translate, status: string): string {
  switch (status) {
    case "pending":
      return t("Waiting to be added to library");
    case "in_library":
      return t("Already in your library");
    case "failed":
      return t("Failed to add (reset to retry)");
    default:
      return "";
  }
}

export function filterLabel(t: Translate, filter: ItemFilter): string {
  switch (filter) {
    case "to_add":
      return t("To add");
    case "in_library":
      return t("In library");
    case "all":
      return t.pt("selection", "All");
  }
}

const STATUS_ORDER: Record<string, number> = { pending: 0, failed: 1, in_library: 2 };

export function groupItemsByStatus<T extends { effective_status: string; discovered_at: string }>(
  items: T[],
): T[] {
  return [...items].sort((a, b) => {
    const order = (STATUS_ORDER[a.effective_status] ?? 3) - (STATUS_ORDER[b.effective_status] ?? 3);
    if (order !== 0) {
      return order;
    }
    return new Date(a.discovered_at).getTime() - new Date(b.discovered_at).getTime();
  });
}

export function listUrlOf(list: { list_url?: string | null; config?: unknown }): string {
  if (list.list_url) {
    return list.list_url;
  }
  const config = list.config;
  if (config && typeof config === "object" && "list_url" in config) {
    const value = config.list_url;
    if (typeof value === "string") {
      return value;
    }
  }
  return "";
}
