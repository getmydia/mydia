/** The Downloads page's URL state (`DownloadsLive.Paths` / `ListView.parse_filters/2`). */
import { type IssueKind, parseIssueKind } from "./issues";

export type QueueTab = "downloads" | "issues" | "unmatched" | "history";
export type QueueView = "active" | "imported";
export const STATUS_KEYS = ["downloading", "stalled", "paused", "queued", "importing"] as const;
export const IMPORTED_STATUS_KEYS = ["seeding", "paused"] as const;
export type StatusKey = (typeof STATUS_KEYS)[number] | (typeof IMPORTED_STATUS_KEYS)[number];

/** The statuses a view of the Downloads tab can be filtered by. */
export function statusKeys(view: QueueView): readonly StatusKey[] {
  return view === "imported" ? IMPORTED_STATUS_KEYS : STATUS_KEYS;
}

export type QueueSearch = {
  tab: QueueTab;
  view: QueueView;
  q: string | null;
  client: string | null;
  status: StatusKey | null;
  kind: IssueKind | null;
  download: string | null;
};

function text(value: unknown): string | null {
  if (typeof value === "number") {
    return String(value);
  }
  if (typeof value !== "string") {
    return null;
  }
  const trimmed = value.trim();
  return trimmed === "" ? null : trimmed;
}

/** Router `validateSearch`: keeps the raw strings (the router would otherwise parse `q=2024` into a number). */
export function validateQueueSearch(raw: Record<string, unknown>): Record<string, string> {
  const out: Record<string, string> = {};
  for (const key of ["tab", "view", "q", "client", "status", "kind", "download"]) {
    const value = text(raw[key]);
    if (value != null) {
      out[key] = value;
    }
  }
  return out;
}

/**
 * `ListView.normalize_legacy/1`, `parse_tab/1`, `parse_view/1` and
 * `parse_filters/2`: `status` only exists in the Active and Imported
 * views of the Downloads tab, each with its own values, and `kind` only on the
 * Issues tab. The History tab is not in Elixir. The Unmatched tab was `external`, and part of it was the
 * `needs_matching` kind of the Issues tab.
 */
export function parseQueueSearch(raw: Record<string, unknown>): QueueSearch {
  let tab = text(raw.tab);
  let view = text(raw.view);
  let status = text(raw.status);
  if (tab === "queue") {
    tab = null;
  }
  if (tab === "completed") {
    tab = null;
    view = "imported";
    status = null;
  }
  if (tab === "external" || (tab === "issues" && text(raw.kind) === "needs_matching")) {
    tab = "unmatched";
  }
  const parsedTab: QueueTab =
    tab === "issues" || tab === "unmatched" || tab === "history" ? tab : "downloads";
  const parsedView: QueueView = view === "imported" ? "imported" : "active";
  return {
    tab: parsedTab,
    view: parsedView,
    q: text(raw.q),
    client: text(raw.client),
    status:
      parsedTab === "downloads" &&
      (statusKeys(parsedView) as readonly string[]).includes(status ?? "")
        ? (status as StatusKey)
        : null,
    kind: parsedTab === "issues" ? parseIssueKind(text(raw.kind)) : null,
    download: text(raw.download),
  };
}

/** `Paths.downloads_path/2`: defaults are left out and the key order is fixed. */
export function queuePath(state: QueueSearch, overrides: Partial<QueueSearch> = {}): string {
  const values = { ...state, ...overrides };
  const entries: [string, string | null][] = [
    ["tab", values.tab === "downloads" ? null : values.tab],
    ["view", values.view === "active" ? null : values.view],
    ["q", values.q],
    ["client", values.client],
    ["status", values.status],
    ["kind", values.kind],
    ["download", values.download],
  ];
  const params = new URLSearchParams();
  for (const [key, value] of entries) {
    if (value != null) {
      params.set(key, value);
    }
  }
  const query = params.toString();
  return query ? `/downloads?${query}` : "/downloads";
}
