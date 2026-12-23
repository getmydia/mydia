import { english, type Msgid, msgid } from "../../i18n";
import type { IconName } from "./icons";

/**
 * How an activity entry is shown: `Mydia.Events.Presentation` (`@entries`,
 * `for_event/1`, `detail/1`, with `Presentation.Changes`,
 * `Presentation.Requests` and `Presentation.RelativeTime`).
 *
 * The detail half is English data, as in Elixir.
 */
export type Entry = {
  icon: IconName;
  /** A Tailwind text colour; `null` means "derive from severity". */
  color: string | null;
  title: Msgid;
  /** `feed?: false`: recorded, but kept out of the activity feed. */
  hidden?: true;
};

/** The 51 registered types, in `@entries` order. */
export const PRESENTATION: Record<string, Entry> = {
  // media_item.*
  "media_item.added": { icon: "plus-circle", color: "text-info", title: msgid("Added to library") },
  "media_item.updated": {
    icon: "arrow-path",
    color: "text-info",
    title: msgid("Updated", "event title"),
  },
  "media_item.removed": {
    icon: "trash",
    color: "text-error",
    title: msgid("Removed from library"),
  },
  "media_item.monitoring_changed": {
    icon: "eye",
    color: "text-warning",
    title: msgid("Monitoring changed"),
  },
  "media_item.episodes_refreshed": {
    icon: "arrow-path",
    color: "text-info",
    title: msgid("Episodes refreshed"),
  },
  "media_item.episode_titles_updated": {
    icon: "pencil-square",
    color: "text-info",
    title: msgid("Episode titles updated"),
  },
  "media_item.duplicate_provider_id": {
    icon: "exclamation-triangle",
    color: "text-warning",
    title: msgid("Duplicate provider id skipped"),
  },
  // media_file.*
  "media_file.imported": {
    icon: "document-check",
    color: "text-success",
    title: msgid("File imported"),
  },
  "media_file.upgraded": {
    icon: "arrow-up-circle",
    color: "text-success",
    title: msgid("File upgraded"),
  },
  "media_file.upgrade_rejected": {
    icon: "x-circle",
    color: "text-warning",
    title: msgid("Upgrade rejected"),
  },
  "media_item.library_moved": {
    icon: "arrow-right-circle",
    color: "text-info",
    title: msgid("Moved to library"),
  },
  "media_item.library_move_failed": {
    icon: "exclamation-triangle",
    color: "text-warning",
    title: msgid("Library move failed"),
  },
  "media_file.pruned": { icon: "trash", color: "text-info", title: msgid("Duplicate pruned") },
  "media_file.returned_to_review": {
    icon: "arrow-uturn-left",
    color: "text-warning",
    title: msgid("Returned to review"),
  },
  "media_file.prune_undone": {
    icon: "arrow-uturn-left",
    color: "text-warning",
    title: msgid("Duplicate prune undone"),
  },
  // download.*
  "download.initiated": {
    icon: "arrow-down-tray",
    color: "text-primary",
    title: msgid("Download started"),
  },
  "download.adopted": {
    icon: "inbox-arrow-down",
    color: "text-info",
    title: msgid("Adopted from download client"),
  },
  "download.completed": {
    icon: "check-circle",
    color: "text-success",
    title: msgid("Download completed"),
  },
  "download.failed": { icon: "x-circle", color: "text-error", title: msgid("Download failed") },
  "download.cancelled": {
    icon: "minus-circle",
    color: "text-warning",
    title: msgid("Download cancelled"),
  },
  "download.paused": {
    icon: "pause-circle",
    color: "text-warning",
    title: msgid("Download paused"),
  },
  "download.resumed": { icon: "play-circle", color: "text-info", title: msgid("Download resumed") },
  "download.stalled": {
    icon: "exclamation-triangle",
    color: "text-warning",
    title: msgid("Download stalled"),
  },
  "download.unstalled": {
    icon: "arrow-path",
    color: "text-success",
    title: msgid("Download recovered"),
  },
  "download.auto_reject_suppressed": {
    icon: "shield-exclamation",
    color: "text-warning",
    title: msgid("Auto-reject suppressed"),
  },
  "download.cleared": {
    icon: "archive-box-x-mark",
    color: "text-base-content/60",
    title: msgid("Download cleared"),
  },
  // media_request.*: no EventText clause.
  "media_request.created": {
    icon: "inbox-arrow-down",
    color: "text-info",
    title: msgid("Requested"),
  },
  "media_request.approved": {
    icon: "check-circle",
    color: "text-success",
    title: msgid("Request approved"),
  },
  "media_request.rejected": {
    icon: "x-circle",
    color: "text-warning",
    title: msgid("Request rejected"),
  },
  // job.*
  "job.executed": { icon: "cog-6-tooth", color: "text-success", title: msgid("Job executed") },
  "job.failed": { icon: "exclamation-triangle", color: "text-error", title: msgid("Job failed") },
  // search.*
  "search.started": {
    icon: "magnifying-glass",
    color: "text-info",
    title: msgid("Search started"),
  },
  "search.completed": {
    icon: "magnifying-glass",
    color: "text-success",
    title: msgid("Search completed"),
  },
  "search.no_results": {
    icon: "magnifying-glass",
    color: "text-warning",
    title: msgid("No results"),
  },
  "search.filtered_out": {
    icon: "funnel",
    color: "text-warning",
    title: msgid("All results filtered out"),
  },
  "search.deferred": { icon: "clock", color: "text-info", title: msgid("Grab delayed") },
  "search.skipped_unavailable": {
    icon: "calendar",
    color: "text-info",
    title: msgid("Waiting for release"),
  },
  "search.identity_shadow": {
    icon: "scale",
    color: "text-info",
    title: msgid("Identity check disagreed"),
  },
  "search.error": {
    icon: "exclamation-circle",
    color: "text-error",
    title: msgid("Search failed"),
  },
  "search.backoff_applied": {
    icon: "clock",
    color: "text-warning",
    title: msgid("Search backoff applied"),
  },
  "search.backoff_reset": {
    icon: "arrow-path",
    color: "text-success",
    title: msgid("Search backoff cleared"),
  },
  // plugin.*
  "plugin.http_request": {
    icon: "globe-alt",
    color: null,
    title: msgid("Plugin request"),
    hidden: true,
  },
  "plugin.update_available": {
    icon: "arrow-up-circle",
    color: "text-info",
    title: msgid("Plugin update available"),
  },
  // playback.*
  "playback.started": { icon: "play", color: "text-info", title: msgid("Playback started") },
  "playback.progressed": {
    icon: "forward",
    color: "text-info",
    title: msgid("Playback progressed"),
  },
  "playback.paused": { icon: "pause", color: "text-info", title: msgid("Playback paused") },
  "playback.finished": {
    icon: "check-circle",
    color: "text-success",
    title: msgid("Playback finished"),
  },
  "playback.unwatched": { icon: "eye-slash", color: "text-info", title: msgid("Marked unwatched") },
  // smart_space.*: no EventText clause.
  "smart_space.cleanup": {
    icon: "sparkles",
    color: "text-info",
    title: msgid("Smart Space moved watched TV to the trash"),
  },
  "smart_space.run": {
    icon: "sparkles",
    color: "text-info",
    title: msgid("Smart Space ran"),
    hidden: true,
  },
  "smart_space.misconfigured": {
    icon: "exclamation-triangle",
    color: "text-warning",
    title: msgid("Smart Space skipped: selected users not found"),
  },
};

/** `Presentation.feed_hidden_types/0`. */
export const FEED_HIDDEN_TYPES = Object.entries(PRESENTATION)
  .filter(([, presentation]) => presentation.hidden)
  .map(([type]) => type);

type Metadata = Record<string, unknown>;
export type EventLike = {
  type: string;
  severity: string;
  metadata: Metadata | Record<string, never>;
};

const severityIcon = (s: string): IconName =>
  s === "error"
    ? "exclamation-circle"
    : s === "warning"
      ? "exclamation-triangle"
      : "information-circle";
const severityColor = (s: string) =>
  s === "error" ? "text-error" : s === "warning" ? "text-warning" : "text-info";

/** `humanize_type/1`: "a.b_c" -> "A b c". */
const humanizeType = (type: string) => capitalize(type.replace(/\./g, " ").replace(/_/g, " "));

/** Elixir `String.capitalize/1`. */
function capitalize(s: string): string {
  return s ? s.charAt(0).toUpperCase() + s.slice(1).toLowerCase() : s;
}

/** `for_event/1` without the title and detail: the entry's, or by severity for an unregistered type. */
export function presentation(event: EventLike): { icon: IconName; color: string } {
  const entry = PRESENTATION[event.type];
  return {
    icon: entry?.icon ?? severityIcon(event.severity),
    color: entry?.color ?? severityColor(event.severity),
  };
}

/** `EventText.title/2`. An unregistered type has only its English name. */
export function eventTitle(t: (id: string) => string, event: Pick<EventLike, "type">): string {
  const entry = PRESENTATION[event.type];
  return entry ? t(entry.title) : humanizeType(event.type);
}

// Elixir truthiness: only nil (null/undefined here) and false are falsy.
const truthy = (v: unknown) => v !== null && v !== undefined && v !== false;
const or = <T>(v: unknown, fallback: T) => (truthy(v) ? v : fallback);
/** `"#{v}"`. */
const str = (v: unknown) => (v === null || v === undefined ? "" : String(v));
const isInt = (v: unknown): v is number => typeof v === "number" && Number.isInteger(v);

/** `Float.round(x, places)` as Elixir prints it: a whole number keeps ".0". */
export function roundFloat(x: number, places: number): string {
  const r = Math.round(x * 10 ** places) / 10 ** places;
  return Number.isInteger(r) ? r.toFixed(1) : String(r);
}

const titleOf = (m: Metadata) => str(or(m.title, "Unknown"));
const pad = (n: unknown) => str(n).padStart(2, "0");
const pluralizeUnit = (count: unknown, unit: string) =>
  count === 1 ? `1 ${unit}` : `${str(count)} ${unit}s`;

function mediaTypeLabel(t: unknown): string | null {
  return t === "movie" ? "movie" : t === "tv_show" ? "TV show" : null;
}

function episodePart(m: Metadata): string {
  if (truthy(m.season_number) && truthy(m.episode_number)) {
    return ` S${pad(m.season_number)}E${pad(m.episode_number)}`;
  }
  if (truthy(m.season_number)) {
    return ` S${pad(m.season_number)}`;
  }
  return "";
}

const searchSubject = (m: Metadata) => titleOf(m) + episodePart(m);

function episodeTitleLabel(title: unknown): string {
  return typeof title === "string" && title.trim() !== "" ? title.trim() : "TBA";
}

function humanizeBytes(bytes: number): string {
  if (bytes >= 1_073_741_824) {
    return `${roundFloat(bytes / 1_073_741_824, 1)} GB`;
  }
  if (bytes >= 1_048_576) {
    return `${roundFloat(bytes / 1_048_576, 1)} MB`;
  }
  return `${bytes} B`;
}

function audioOf(m: Metadata, prefix: string): string {
  const langs = m[`${prefix}_audio_languages`];
  return Array.isArray(langs) && langs.length > 0
    ? langs.map((l) => String(l).toUpperCase()).join("+")
    : "untagged";
}

const resolutionOf = (m: Metadata, prefix: string) => str(or(m[`${prefix}_resolution`], "unknown"));

/** `RelativeTime.describe/1`: "in 3 days" for a future ISO 8601 timestamp. */
export function describeFuture(iso: unknown, now: Date = new Date()): string {
  if (typeof iso !== "string") {
    return "unknown";
  }
  const at = Date.parse(iso);
  if (Number.isNaN(at)) {
    return iso;
  }
  const diff = Math.trunc((at - now.getTime()) / 1000);
  if (diff <= 0) {
    return "now";
  }
  if (diff < 60) {
    return `in ${pluralizeUnit(diff, "second")}`;
  }
  if (diff < 3600) {
    return `in ${pluralizeUnit(Math.floor(diff / 60), "minute")}`;
  }
  if (diff < 86_400) {
    const rounded = Math.round((diff / 3600) * 10) / 10;
    return Number.isInteger(rounded)
      ? `in ${pluralizeUnit(rounded, "hour")}`
      : `in ${rounded} hours`;
  }
  return `in ${pluralizeUnit(Math.floor(diff / 86_400), "day")}`;
}

function backoffReason(reason: unknown): string {
  if (reason === "no_results") {
    return "no results found";
  }
  if (reason === "all_filtered") {
    return "all results filtered out";
  }
  return typeof reason === "string" ? reason : "search failed";
}

function backoffResourceType(m: Metadata): string {
  if (truthy(m.episode_id)) {
    return "episode";
  }
  if (truthy(m.season_number) && !truthy(m.episode_number)) {
    return `season ${str(m.season_number)}`;
  }
  return "show";
}

/** `Changes` `@simple_change_fields`. */
export const SIMPLE_CHANGE_FIELDS = [
  "title",
  "original_title",
  "year",
  "monitored",
  "monitor_new_seasons",
  "category",
  "category_override",
  "poster_override",
  "tmdb_id",
  "tvdb_id",
];

/** `EventText.field_label/1`'s msgids. */
export const FIELD_LABELS: Record<string, Msgid> = {
  title: msgid("Title", "changed field"),
  original_title: msgid("Original Title"),
  year: msgid("Year", "changed field"),
  monitored: msgid("Monitoring", "changed field"),
  monitor_new_seasons: msgid("New season monitoring"),
  category: msgid("Category", "changed field"),
  category_override: msgid("Category override"),
  poster_override: msgid("Poster", "changed field"),
  tmdb_id: msgid("TMDB ID"),
  tvdb_id: msgid("TVDB ID"),
  overview: msgid("Description", "changed field"),
  poster: msgid("Poster", "changed field"),
  backdrop: msgid("Backdrop", "changed field"),
  tagline: msgid("Tagline", "changed field"),
  rating: msgid("Rating", "changed field"),
  runtime: msgid("Runtime", "changed field"),
  genres: msgid("Genres", "changed field"),
  cast: msgid("Cast", "changed field"),
  crew: msgid("Crew", "changed field"),
};

/** `Phoenix.Naming.humanize/1` on a string. */
function humanize(s: string): string {
  return capitalize((s.endsWith("_id") ? s.slice(0, -3) : s).replace(/_/g, " "));
}

/** `Changes.field_label/1` (English; the expanded view translates through EventText). */
export function fieldLabel(field: unknown): string {
  return typeof field === "string"
    ? english(FIELD_LABELS[field] ?? humanize(field))
    : "Unknown field";
}

/** Small Elixir maps iterate in key order. */
export const sortedKeys = (m: object) => Object.keys(m).sort();

const isMap = (v: unknown): v is Metadata =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** `Changes.summary/1`. */
function changesSummary(changes: unknown): string | null {
  if (!isMap(changes) || Object.keys(changes).length === 0) {
    return null;
  }
  const parts: string[] = [];
  const fields = changes.metadata_fields;
  if (Array.isArray(fields)) {
    const names = fields.slice(0, 3).map((f) => {
      const name =
        isMap(f) && typeof f.field === "string" ? f.field : typeof f === "string" ? f : "field";
      return fieldLabel(name);
    });
    const remaining = fields.length - 3;
    parts.push(remaining > 0 ? `${names.join(", ")} +${remaining} more` : names.join(", "));
  }
  for (const key of sortedKeys(changes)) {
    if (SIMPLE_CHANGE_FIELDS.includes(key)) {
      parts.push(fieldLabel(key));
    }
  }
  return parts.length ? parts.join(", ") : null;
}

/** `Requests.detail/1`'s "Requester: Title (Year)". */
function requestSubject(m: Metadata): string {
  const subject = truthy(m.year) ? `${titleOf(m)} (${str(m.year)})` : titleOf(m);
  return truthy(m.requester) ? `${str(m.requester)}: ${subject}` : subject;
}

const PLAIN_DOWNLOAD_TYPES = [
  "download.initiated",
  "download.completed",
  "download.cancelled",
  "download.paused",
  "download.resumed",
  "download.unstalled",
  "download.auto_reject_suppressed",
  "download.adopted",
];

const PLAYBACK_TYPES = [
  "playback.started",
  "playback.progressed",
  "playback.paused",
  "playback.finished",
  "playback.unwatched",
];

const joinPresent = (parts: unknown[]) =>
  parts.filter((p): p is string => typeof p === "string").join(", ");

/** `Presentation.detail/1`: the contextual half of the label, or `null` for title-only. */
export function detail(event: EventLike, now: Date = new Date()): string | null {
  const m: Metadata = event.metadata ?? {};
  switch (event.type) {
    case "media_item.added": {
      const label = mediaTypeLabel(m.media_type);
      return label ? `${titleOf(m)} (${label})` : titleOf(m);
    }
    case "media_item.updated": {
      const base = truthy(m.reason) ? `${titleOf(m)}, ${str(m.reason).toLowerCase()}` : titleOf(m);
      const summary = changesSummary(m.changes);
      return summary ? `${base} (${summary})` : base;
    }
    case "media_item.removed":
      return titleOf(m);
    case "media_item.monitoring_changed":
      return `${titleOf(m)}, monitoring ${truthy(m.monitored) ? "enabled" : "disabled"}`;
    case "media_item.episodes_refreshed": {
      const count = or(m.episode_count, 0);
      return `${titleOf(m)}, ${str(count)} ${count === 1 ? "episode" : "episodes"}`;
    }
    case "media_item.episode_titles_updated": {
      const changes = m.changes;
      if (m.count === 1 && Array.isArray(changes) && changes.length === 1 && isMap(changes[0])) {
        const c = changes[0];
        return `${titleOf(m)}, S${pad(c.season)}E${pad(c.episode)} "${episodeTitleLabel(c.old)}" → "${episodeTitleLabel(c.new)}"`;
      }
      if (isInt(m.count) && m.count > 1) {
        return `${titleOf(m)}, ${m.count} episode titles updated`;
      }
      return titleOf(m);
    }
    case "media_file.imported": {
      const title = str(or(m.media_title, "Unknown"));
      const descriptor = or(m.resolution, or(m.file_path, null));
      return descriptor === null || descriptor === "unknown"
        ? title
        : `${title} ${str(descriptor)}`;
    }
    case "media_file.upgraded": {
      if (m.reason === "language") {
        return `${titleOf(m)}, audio ${audioOf(m, "old")} to ${audioOf(m, "new")}`;
      }
      const base = `${titleOf(m)}, ${resolutionOf(m, "old")} to ${resolutionOf(m, "new")}`;
      return truthy(m.delta) ? `${base} (score +${str(m.delta)})` : base;
    }
    case "media_file.upgrade_rejected": {
      const base =
        m.reason === "language"
          ? `${titleOf(m)}, kept audio ${audioOf(m, "old")} over ${audioOf(m, "new")}`
          : `${titleOf(m)}, kept ${resolutionOf(m, "old")} over ${resolutionOf(m, "new")}`;
      return truthy(m.blacklisted) ? `${base}, release blacklisted` : base;
    }
    case "media_item.library_moved":
    case "media_item.library_move_failed": {
      const moved = Number(or(m.moved, 0)) > 0 ? pluralizeUnit(m.moved, "file") : "nothing";
      const to = truthy(m.library) ? ` to ${str(m.library)}` : "";
      const skipped = Number(or(m.skipped, 0)) > 0 ? `, ${str(m.skipped)} skipped` : "";
      return `${titleOf(m)}, ${moved} moved${to}${skipped}`;
    }
    case "media_file.pruned":
    case "media_file.prune_undone": {
      const pruned = event.type === "media_file.pruned";
      const list = pruned ? m.trashed : m.restored;
      const count = Array.isArray(list) ? list.length : 0;
      const base = `${titleOf(m)}, ${count} ${count === 1 ? "file" : "files"} ${pruned ? "trashed" : "restored"}`;
      const bytes = pruned ? m.bytes_reclaimed : m.bytes_restored;
      return isInt(bytes) && bytes > 0
        ? `${base}, ${humanizeBytes(bytes)} ${pruned ? "reclaimed" : "returned"}`
        : base;
    }
    case "media_file.returned_to_review":
      return typeof m.file_path === "string"
        ? `${titleOf(m)}, ${m.file_path.split("/").pop()} sent to review`
        : titleOf(m);
    case "media_request.rejected": {
      const reason = m.rejection_reason;
      return typeof reason === "string" && reason !== ""
        ? `${requestSubject(m)} (reason: ${reason})`
        : requestSubject(m);
    }
    case "media_request.created":
    case "media_request.approved":
      return requestSubject(m);
    case "download.stalled":
      return truthy(m.message) ? `${titleOf(m)} (${str(m.message)})` : titleOf(m);
    case "download.cleared":
      return truthy(m.download_client) ? `${titleOf(m)} (${str(m.download_client)})` : titleOf(m);
    case "download.failed": {
      const subject = titleOf(m) + episodePart(m);
      const error = str(or(m.error_message, "Unknown error"));
      return truthy(m.selected_release)
        ? `${subject}: ${str(m.selected_release)} (${error})`
        : `${subject} (${error})`;
    }
    case "job.executed":
      return joinPresent([
        str(or(m.job_name, "Unknown job")),
        truthy(m.items_processed) ? `processed ${str(m.items_processed)} items` : null,
        truthy(m.duration_ms) ? `in ${str(m.duration_ms)}ms` : null,
      ]);
    case "job.failed":
      return `${str(or(m.job_name, "Unknown job"))} (${str(or(m.error_message, "Unknown error"))})`;
    case "search.started":
    case "search.no_results":
      return searchSubject(m);
    case "search.completed": {
      const count = or(m.results_count, 0);
      const base = `${searchSubject(m)}, ${str(count)} ${count === 1 ? "result" : "results"}`;
      return truthy(m.selected_release) ? `${base}, selected ${str(m.selected_release)}` : base;
    }
    case "search.filtered_out":
      return `${searchSubject(m)}, ${str(or(m.results_count, 0))} rejected`;
    case "search.deferred":
      return `${searchSubject(m)}, waiting for better releases, grab ${describeFuture(m.grab_after ?? null, now)}`;
    case "search.skipped_unavailable":
      return `${searchSubject(m)}, not searched until ${str(or(m.eligible_on, "released"))} (minimum availability: ${str(m.level)})`;
    case "search.identity_shadow":
      return `${searchSubject(m)}: title gate picked ${str(or(m.legacy_pick, "nothing"))}, identity check picked ${str(or(m.exact_pick, "nothing"))}`;
    case "search.error":
      return `${searchSubject(m)} (${str(or(m.error_message, "Unknown error"))})`;
    case "search.backoff_applied":
      return (
        `${searchSubject(m)} (${backoffResourceType(m)}), ${backoffReason(m.reason)}, ` +
        `attempt #${str(or(m.failure_count, 1))}, next search ${describeFuture(m.next_eligible_at ?? null, now)}`
      );
    case "search.backoff_reset": {
      const count = or(m.previous_failure_count, 0);
      return `${searchSubject(m)} (${backoffResourceType(m)}), backoff cleared after ${str(count)} failed ${count === 1 ? "attempt" : "attempts"}`;
    }
    case "plugin.http_request": {
      const call = `${str(or(m.slug, "unknown"))}: ${str(or(m.method, "GET"))} ${str(or(m.host, "unknown host"))}`;
      const parts = joinPresent([
        truthy(m.status) ? str(m.status) : null,
        truthy(m.duration_ms) ? `${str(m.duration_ms)}ms` : null,
      ]);
      return parts ? `${call} (${parts})` : call;
    }
    case "plugin.update_available":
      return `${str(or(m.slug, "unknown"))} ${str(or(m.current_version, "unknown"))} to ${str(or(m.latest_version, "unknown"))}`;
  }
  if (PLAIN_DOWNLOAD_TYPES.includes(event.type)) {
    return titleOf(m);
  }
  if (PLAYBACK_TYPES.includes(event.type)) {
    const parts = joinPresent([
      truthy(m.completion_percentage) ? `${str(m.completion_percentage)}% watched` : null,
      truthy(m.origin) ? `from ${str(m.origin)}` : null,
    ]);
    return parts || null;
  }
  const fallback = or(m.title, or(m.description, null));
  return fallback === null ? null : str(fallback);
}
