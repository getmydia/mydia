import { serverText } from "../../i18n/serverMessages";
import type { DownloadView, ExternalTorrent } from "./api";
import { displayTitle, type Translate } from "./format";

/**
 * The kinds `DownloadsLive.IssueList` classifies downloads into, in chip order.
 * `needs_matching` rows are client torrents with no download row.
 */
export const ISSUE_KINDS = [
  "needs_matching",
  "unresolved",
  "import_failed",
  "download_failed",
  "missing",
  "removal_failed",
] as const;
export type IssueKind = (typeof ISSUE_KINDS)[number];

export function parseIssueKind(value: string | null | undefined): IssueKind | null {
  return (ISSUE_KINDS as readonly string[]).includes(value ?? "") ? (value as IssueKind) : null;
}

export function issueKindLabel(t: Translate, kind: IssueKind): string {
  switch (kind) {
    case "needs_matching":
      return t("Needs matching");
    case "unresolved":
      return t("Unresolved files");
    case "import_failed":
      return t("Import failed");
    case "download_failed":
      return t("Download failed");
    case "missing":
      return t("Missing from client");
    case "removal_failed":
      return t("Couldn't remove");
  }
}

/**
 * `IssueList.kind/1`: the first matching rule wins. An unresolved match
 * outranks everything and a removal still pending outranks the failure before
 * it. A client error on an imported download is not an issue.
 */
export function issueKind(download: DownloadView): DownloadIssueKind | null {
  if (download.match_status === "unresolved_files") {
    return "unresolved";
  }
  if (download.removal_error != null) {
    return "removal_failed";
  }
  if (download.import_failed_at != null) {
    return "import_failed";
  }
  if (download.status === "failed" && download.imported_at == null) {
    return "download_failed";
  }
  if (download.status === "missing") {
    return "missing";
  }
  return null;
}

/**
 * `DownloadsLive.Rows.annotate_rematch_eligibility/1` plus the row's own
 * condition (`is_nil(download.match_status) and download.rematch_eligible?`):
 * only an imported, single-target row resolving to one imported file can be
 * re-matched as a unit.
 */
export function rematchEligible(download: DownloadView): boolean {
  return (
    download.imported_at != null &&
    download.match_status == null &&
    download.rematch_eligible === true
  );
}

type DownloadIssueKind = Exclude<IssueKind, "needs_matching">;

type IssueRow = {
  id: string;
  title: string;
  subtitle: string | null;
  reason: string;
  client: string | null;
  mediaItemId: string | null;
  updatedAt: string | null;
};
export type DownloadIssue = IssueRow & { kind: DownloadIssueKind; download: DownloadView };
export type TorrentIssue = IssueRow & { kind: "needs_matching"; torrent: ExternalTorrent };
export type Issue = DownloadIssue | TorrentIssue;

function reasonFor(t: Translate, kind: DownloadIssueKind, download: DownloadView): string {
  switch (kind) {
    case "unresolved":
      return t("Some files could not be matched");
    case "removal_failed":
      return t("Couldn't remove from %{client}: %{error}", {
        client: download.download_client ?? "",
        error: download.removal_error ?? "",
      });
    case "import_failed":
      return t("Import failed: %{error}", {
        error: download.import_last_error
          ? serverText(download.import_last_error)
          : t("unknown error"),
      });
    case "download_failed":
      return t("Download failed: %{error}", {
        error: download.error_message ?? t("unknown error"),
      });
    case "missing":
      return t("Removed from client");
  }
}

/** `IssueList.build/2`: issue rows ordered by kind (chip order), then newest first. */
export function buildIssues(
  t: Translate,
  needsMatching: ExternalTorrent[],
  downloads: DownloadView[],
): Issue[] {
  const issues: Issue[] = needsMatching.map((torrent) => ({
    kind: "needs_matching",
    id: torrent.id,
    title: torrent.title,
    subtitle: torrent.parsed_title ? t("Parsed: %{title}", { title: torrent.parsed_title }) : null,
    reason: t("No library match"),
    client: torrent.client,
    mediaItemId: null,
    updatedAt: null,
    torrent,
  }));
  for (const download of downloads) {
    const kind = issueKind(download);
    if (kind == null) {
      continue;
    }
    const title = displayTitle(download);
    issues.push({
      kind,
      id: download.id,
      title,
      subtitle: title !== download.title ? download.title : null,
      reason: reasonFor(t, kind, download),
      client: download.download_client ?? null,
      mediaItemId: download.library_item_id ?? null,
      updatedAt: download.updated_at,
      download,
    });
  }
  const order = (kind: IssueKind) => ISSUE_KINDS.indexOf(kind);
  const time = (issue: Issue) => (issue.updatedAt ? new Date(issue.updatedAt).getTime() : 0);
  return issues.sort(
    (a, b) => order(a.kind) - order(b.kind) || time(b) - time(a) || a.title.localeCompare(b.title),
  );
}

export function issueCounts(issues: Issue[]): Record<IssueKind, number> {
  const counts = Object.fromEntries(ISSUE_KINDS.map((kind) => [kind, 0])) as Record<
    IssueKind,
    number
  >;
  for (const issue of issues) {
    counts[issue.kind] += 1;
  }
  return counts;
}

export function matchesQuery(fields: (string | null)[], q: string | null): boolean {
  if (!q) {
    return true;
  }
  const needle = q.toLowerCase();
  return fields.some((field) => field?.toLowerCase().includes(needle));
}

/** `Downloads.removed_client_groups/0`: orphaned rows (`no_client`) grouped by the client they name. */
export function removedClientGroups(
  downloads: DownloadView[],
): { client: string; count: number }[] {
  const counts = new Map<string, number>();
  for (const download of downloads) {
    if (download.import_failure_reason === "no_client" && download.download_client) {
      counts.set(download.download_client, (counts.get(download.download_client) ?? 0) + 1);
    }
  }
  return [...counts.entries()]
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([client, count]) => ({ client, count }));
}

/** `ListView.slugify/1`: a DOM-id-safe slug for an operator-supplied client name. */
export function slugify(name: string): string {
  return (
    name
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, "-")
      .replace(/^-+|-+$/g, "") || "client"
  );
}
