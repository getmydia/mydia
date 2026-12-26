import { npt, nt, pt, t } from "../../i18n";
import { PRESENTATION } from "../system/presentation";

export const isMap = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

export const asMap = (value: unknown): Record<string, unknown> => (isMap(value) ? value : {});

export const asList = (value: unknown): unknown[] => (Array.isArray(value) ? value : []);

export const asStringList = (value: unknown): string[] =>
  Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];

export function formatBytes(bytes: unknown): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) {
    return "—";
  }
  if (bytes >= 1_048_576) {
    return `${(bytes / 1_048_576).toFixed(1)} MB`;
  }
  if (bytes >= 1_024) {
    return `${(bytes / 1_024).toFixed(1)} KB`;
  }
  return `${bytes} B`;
}

export type CapLine = { label: string; isNew: boolean };

export type CapGroup = {
  key: "talks_to" | "can_see" | "can_change" | "adds";
  title: string;
  emphasized: boolean;
  lines: CapLine[];
};

export type CapSummary = { groups: CapGroup[]; also: CapLine[] };

type Entry = [string, CapLine];

const GROUP_ORDER: { key: CapGroup["key"]; emphasized: boolean }[] = [
  { key: "talks_to", emphasized: true },
  { key: "can_see", emphasized: false },
  { key: "can_change", emphasized: false },
  { key: "adds", emphasized: false },
];

function groupTitle(key: CapGroup["key"]): string {
  switch (key) {
    case "talks_to":
      return t("Talks to");
    case "can_see":
      return t("Can see");
    case "can_change":
      return t("Can change");
    case "adds":
      return t("Adds to Mydia");
  }
}

export function dataLabel(namespace: string): string {
  switch (namespace) {
    case "media_item":
      return t("Media items");
    case "playback_progress":
      return t("Watch progress");
    case "library_item":
      return t("Library items");
    case "media_request":
      return t("Requests");
    case "download":
      return t("Downloads");
    case "collection":
      return t("Collections");
    case "watch_history":
      return t("Watch history");
    default:
      return namespace;
  }
}

export function capabilitySurfaceLabel(surface: string): string {
  switch (surface) {
    case "playback:watched":
      return t("Mark items watched");
    case "collections:favorite":
      return t("Favorite items");
    case "media:add":
      return t("Add media");
    case "collections:write":
      return t("Edit collections");
    default:
      return surface;
  }
}

export function eventPhrase(event: string): string {
  switch (event) {
    case "media_item.added":
      return t("new titles");
    case "media_item.updated":
      return t("title updates");
    case "media_item.removed":
      return t("removed titles");
    case "media_file.imported":
      return t("new imports");
    case "download.completed":
      return t("finished downloads");
    case "download.failed":
      return t("failed downloads");
    case "playback.started":
      return t("playback starting");
    case "playback.progressed":
      return t("playback progress");
    case "playback.paused":
      return t("paused playback");
    case "playback.finished":
      return t("finished playback");
    case "playback.unwatched":
      return t("items marked unwatched");
    case "media_request.created":
      return t("new requests");
    case "media_request.approved":
      return t("approved requests");
    case "media_request.rejected":
      return t("rejected requests");
    default:
      return event;
  }
}

function joinAnd(items: string[]): string {
  const last = items.at(-1);
  if (last === undefined) {
    return "";
  }
  if (items.length === 1) {
    return last;
  }
  const init = items.slice(0, -1).join(", ");
  return t("%{list} and %{last}", { list: init, last });
}

function renderValue(value: unknown): string {
  return typeof value === "string" ? value : JSON.stringify(value);
}

function values(payload: unknown): string[] {
  if (payload === null || payload === undefined) {
    return [];
  }
  const list = Array.isArray(payload) ? payload : [payload];
  return list.map(renderValue);
}

function flag(group: string, label: string, newValues: string[] | undefined): Entry[] {
  return [[group, { label, isNew: newValues !== undefined }]];
}

function perValue(
  group: string,
  list: string[],
  newValues: string[] | undefined,
  labelFor: (value: string) => string,
): Entry[] {
  return list.map((value) => [
    group,
    { label: labelFor(value), isNew: newValues?.includes(value) ?? false },
  ]);
}

function eventLine(events: string[], kind: "reacts" | "also_reacts", isNew: boolean): Entry[] {
  if (events.length === 0) {
    return [];
  }
  const phrases = joinAnd(events.map(eventPhrase));
  const label =
    kind === "reacts"
      ? t("reacts to %{events}", { events: phrases })
      : t("also reacts to %{events}", { events: phrases });
  return [["also", { label, isNew }]];
}

function entriesFor(cls: string, payload: unknown, newValues: string[] | undefined): Entry[] {
  const list = values(payload);
  switch (cls) {
    case "net:http":
      return perValue("talks_to", list, newValues, (value) => value);
    case "net:private":
      return perValue("talks_to", list, newValues, (value) =>
        t("%{host} (private network)", { host: value }),
      );
    case "data:read":
      return perValue("can_see", list, newValues, dataLabel);
    case "data:search":
      return flag("can_see", t("Search your library as the person using it"), newValues);
    case "users:connections":
      return flag("can_see", t("Accounts people link to it"), newValues);
    case "surfaces:write":
      return perValue("can_change", list, newValues, capabilitySurfaceLabel);
    case "surfaces:page":
      return flag("adds", t("Its own page"), newValues);
    case "surfaces:shelf":
      return flag("adds", t("Suggestions on each person's Home page"), newValues);
    case "events:subscribe": {
      const added =
        newValues === undefined ? [] : list.filter((value) => newValues.includes(value));
      const kept =
        newValues === undefined ? list : list.filter((value) => !newValues.includes(value));
      const addedKind = kept.length === 0 ? "reacts" : "also_reacts";
      return [...eventLine(kept, "reacts", false), ...eventLine(added, addedKind, true)];
    }
    case "schedule:interval":
      return flag("also", t("runs on a schedule"), newValues);
    case "state:kv":
      return flag("also", t("keeps its own storage"), newValues);
    default:
      return flag("also", [cls, ...list].join(" "), newValues);
  }
}

function fieldName(field: Record<string, unknown>): string {
  for (const name of ["label", "key"]) {
    const value = field[name];
    if (typeof value === "string" && value !== "") {
      return value;
    }
  }
  return "settings";
}

function hostFieldEntries(schema: unknown[]): Entry[] {
  const entries: Entry[] = [];
  for (const item of schema) {
    if (!isMap(item)) {
      continue;
    }
    if (item.type !== "url" || item.grants_host !== true) {
      continue;
    }
    entries.push([
      "talks_to",
      { label: t("The server you enter in %{field}", { field: fieldName(item) }), isNew: false },
    ]);
  }
  return entries;
}

/** `MydiaWeb.AdminPluginsLive.CapabilitySummary.build/2`. */
export function capabilitySummary(
  capabilities: unknown,
  newCapabilities: unknown = {},
  settingsSchema: unknown[] = [],
): CapSummary {
  const caps = asMap(capabilities);
  const fresh = asMap(newCapabilities);
  const entries: Entry[] = [...hostFieldEntries(settingsSchema)];
  const classes = Object.keys(caps).sort();
  const capEntries: Entry[] = [];
  for (const cls of classes) {
    const newValues = Object.hasOwn(fresh, cls) ? values(fresh[cls]) : undefined;
    capEntries.push(...entriesFor(cls, caps[cls], newValues));
  }
  const ordered = [...capEntries, ...entries];
  const groups: CapGroup[] = [];
  for (const group of GROUP_ORDER) {
    const lines = ordered.filter(([key]) => key === group.key).map(([, line]) => line);
    if (lines.length > 0) {
      groups.push({
        key: group.key,
        title: groupTitle(group.key),
        emphasized: group.emphasized,
        lines,
      });
    }
  }
  const also = ordered.filter(([key]) => key === "also").map(([, line]) => line);
  return { groups, also };
}

export function newCapabilityCount(summary: CapSummary): number {
  const lines = [...summary.groups.flatMap((group) => group.lines), ...summary.also];
  return lines.filter((line) => line.isNew).length;
}

export function flatCapabilityLabels(capabilities: unknown): string {
  const summary = capabilitySummary(capabilities);
  const labels = [...summary.groups.flatMap((group) => group.lines), ...summary.also].map(
    (line) => line.label,
  );
  return labels.join(", ");
}

export function originBadge(
  origin: string,
  sourceName: string | null,
): { label: string; cls: string } {
  switch (origin) {
    case "bundled":
      return { label: t("Bundled"), cls: "badge-ghost" };
    case "official":
      return { label: t("Mydia store"), cls: "badge-ghost" };
    case "sideloaded":
      return { label: t("Sideloaded"), cls: "badge-ghost" };
    case "source":
      return {
        label: t("Third-party · %{name}", { name: sourceName ?? "" }),
        cls: "badge-warning badge-outline",
      };
    case "removed":
      return { label: t("Source removed"), cls: "badge-ghost" };
    default:
      return { label: t("Unknown source"), cls: "badge-ghost" };
  }
}

/** What a plugin adds to Mydia; null for a kind this version does not know. */
export function addsLabel(kind: string): string | null {
  switch (kind) {
    case "page":
      return t("Adds a page");
    case "shelf":
      return t("Adds a Home shelf");
    case "notifications":
      return t("Sends notifications");
    case "account_sync":
      return t("Syncs an account");
    case "media_server":
      return t("Connects a media server");
    default:
      return null;
  }
}

export function pluginStatusLabel(enabled: boolean): string {
  return pt("plugin status", enabled ? "active" : "inactive");
}

export function pluginToggleLabel(enabled: boolean): string {
  return pt("plugin instance", enabled ? "Disable" : "Enable");
}

export function shelfFailureSummary(failing: number): string {
  return nt(
    "Suggestions failing for %{count} person",
    "Suggestions failing for %{count} people",
    failing,
  );
}

export function shelfFailureText(failing: number, lastError: string | null): string {
  const summary = shelfFailureSummary(failing);
  const message = (lastError ?? "").trim();
  if (message === "") {
    return summary;
  }
  if (message.length <= 160) {
    return t("%{summary}: %{message}", { summary, message });
  }
  return t("%{summary}: %{message}...", { summary, message: message.slice(0, 160) });
}

export function removeConfirmText(
  name: string,
  multiInstance: boolean,
  instanceCount: number,
): string {
  if (multiInstance && instanceCount > 0) {
    return npt(
      "",
      "Remove %{name}? This also deletes its settings, approvals and suggestions, plus %{count} configured server.",
      "Remove %{name}? This also deletes its settings, approvals and suggestions, plus %{count} configured servers.",
      instanceCount,
      { name },
    );
  }
  return t("Remove %{name}? This also deletes its settings, approvals and suggestions.", { name });
}

export function logLevelLabel(level: string): string {
  switch (level) {
    case "info":
      return t("Info+");
    case "warn":
      return t("Warn+");
    case "error":
      return t("Error+");
    default:
      return t("Debug+");
  }
}

export function sourceTag(source: string): string {
  switch (source) {
    case "guest":
      return "log";
    case "wasi":
      return "out";
    case "host":
      return "sys";
    default:
      return "?";
  }
}

export function logRowClass(level: string): string {
  switch (level) {
    case "error":
      return "text-error";
    case "warn":
      return "text-warning";
    case "debug":
      return "text-base-content/50";
    default:
      return "";
  }
}

const LOG_LEVEL_RANK: Record<string, number> = { debug: 0, info: 1, warn: 2, error: 3 };

/** `level_visible?/2` and `query_visible?/2`: whether a live log line passes the modal's filters. */
export function logVisible(
  log: { level: string; message?: string | null },
  level: string,
  query: string,
): boolean {
  const term = query.trim().toLowerCase();
  return (
    (LOG_LEVEL_RANK[log.level] ?? 1) >= (LOG_LEVEL_RANK[level] ?? 0) &&
    (term === "" || (log.message ?? "").toLowerCase().includes(term))
  );
}

/** `net_path/1`: host and path of the audited URL; the full URL is the cell's tooltip. */
export function requestPath(request: { url?: string | null; host?: string | null }): string {
  if (!request.url) {
    return request.host ?? "—";
  }
  const parsed = URL.canParse(request.url) ? new URL(request.url) : null;
  return parsed?.hostname ? `${parsed.hostname}${parsed.pathname}` : request.url;
}

/** `net_row_class/1` */
export function requestRowClass(severity: string): string {
  switch (severity) {
    case "warning":
      return "text-warning";
    case "error":
      return "text-error";
    default:
      return "";
  }
}

/** `net_outcome_class/1` */
export function requestOutcomeClass(outcome: string | null | undefined): string {
  if (outcome === "ok") {
    return "badge-success";
  }
  return outcome ? "badge-error" : "badge-ghost";
}

/** `format_bytes/1`: a failed request has no body, so 0 is a dash. */
export function requestSize(bytes: number | null | undefined): string {
  if (!bytes || bytes < 0) {
    return "—";
  }
  if (bytes >= 1_048_576) {
    return `${(bytes / 1_048_576).toFixed(1)} MB`;
  }
  return bytes >= 1024 ? `${(bytes / 1024).toFixed(1)} KB` : `${bytes} B`;
}

export function journalStatusLabel(status: string): string {
  switch (status) {
    case "undone":
      return t("Undone");
    case "conflict":
      return t("Changed since");
    case "irreversible":
      return t("Can't undo");
    default:
      return status;
  }
}

export function journalStatusClass(status: string): string {
  return status === "undone" ? "badge-ghost" : "badge-warning";
}

export function pageWriteSurface(surface: string): string {
  switch (surface) {
    case "playback:watched":
      return t("Watch history");
    case "collections:favorite":
      return t("Favorites");
    case "collections:write":
      return t("Collections");
    case "media:add":
      return t("Adding media");
    default:
      return surface;
  }
}

/** `Presentation.title_for_type/1`, for the event-selection chips. */
export function eventTypeTitle(eventType: string): string {
  const entry = PRESENTATION[eventType];
  return entry ? t(entry.title) : eventType;
}

/**
 * The plugins Mydia suggests. The list is fixed here, never read from a
 * manifest, so a plugin source cannot advertise itself.
 */
export type SuggestedPlugin = "assistant" | "webhook-notifier";

const SUGGESTED: readonly SuggestedPlugin[] = ["assistant", "webhook-notifier"];

export const isSuggested = (slug: string) => SUGGESTED.some((suggested) => suggested === slug);
