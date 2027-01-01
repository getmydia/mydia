import type { TimeDisplay } from "../../app/timeDisplay";
import type { npt, nt, pt, t as translate } from "../../i18n";
import type { DownloadView, HealthResult } from "./api";

export type Translate = typeof translate & {
  pt: typeof pt;
  nt: typeof nt;
  npt: typeof npt;
};

/** The text for an action refused because a job is working on the download, else `null`. */
export function busyText(t: Translate, code: string | null | undefined): string | null {
  switch (code) {
    case "import_running":
      return t(
        "This download is being imported right now. Try again when the import has finished.",
      );
    case "rematch_running":
      return t(
        "This download is being moved to its new match right now. Try again when that has finished.",
      );
    default:
      return null;
  }
}

function roundFloat(value: number, digits = 2): string {
  return String(Math.round(value * 10 ** digits) / 10 ** digits);
}

/** `MydiaWeb.Formatters.format_file_size/1`. */
export function formatFileSize(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined) {
    return "—";
  }
  if (bytes >= 1_099_511_627_776) {
    return `${roundFloat(bytes / 1_099_511_627_776)} TB`;
  }
  if (bytes >= 1_073_741_824) {
    return `${roundFloat(bytes / 1_073_741_824)} GB`;
  }
  if (bytes >= 1_048_576) {
    return `${roundFloat(bytes / 1_048_576)} MB`;
  }
  if (bytes >= 1024) {
    return `${roundFloat(bytes / 1024)} KB`;
  }
  return `${bytes} B`;
}

/** `DownloadsLive.Format.format_speed/1`. */
export function formatSpeed(bytesPerSecond: number | null | undefined): string {
  if (bytesPerSecond === null || bytesPerSecond === undefined) {
    return "—";
  }
  if (bytesPerSecond >= 1_048_576) {
    return `${roundFloat(bytesPerSecond / 1_048_576)} MB/s`;
  }
  if (bytesPerSecond >= 1024) {
    return `${roundFloat(bytesPerSecond / 1024)} KB/s`;
  }
  return `${bytesPerSecond} B/s`;
}

/** `DownloadsLive.Format.format_eta/1` for an ETA in seconds. */
export function formatEta(t: Translate, seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined) {
    return "—";
  }
  if (seconds < 0) {
    return t.pt("eta", "Now");
  }
  if (seconds < 60) {
    return t("%{count}s", { count: seconds });
  }
  if (seconds < 3600) {
    return t("%{count}m", { count: Math.floor(seconds / 60) });
  }
  if (seconds < 86400) {
    return t("%{count}h", { count: Math.floor(seconds / 3600) });
  }
  return t("%{count}d", { count: Math.floor(seconds / 86400) });
}

export function progressValue(progress: number | null | undefined): number {
  if (!progress || !Number.isFinite(progress)) {
    return 0;
  }
  return Math.max(0, Math.min(100, progress));
}

/** `MydiaWeb.Formatters.format_progress/1`: one decimal place. */
export function formatProgress(progress: number | null | undefined): string {
  return progressValue(progress).toFixed(1);
}

export function formatRatio(ratio: number | null | undefined): string {
  if (ratio === null || ratio === undefined) {
    return "0.00";
  }
  return ratio.toFixed(2);
}

/** `CoreComponents.format_duration/2`: `1h 30m`, `2h`, `45m`, `30s`. */
export function formatDuration(t: Translate, totalSeconds: number): string {
  const seconds = Math.max(0, Math.floor(totalSeconds));
  const hours = Math.floor(seconds / 3600);
  const mins = Math.floor((seconds % 3600) / 60);
  if (hours > 0) {
    return mins > 0
      ? t.pt("runtime", "%{hours}h %{mins}m", { hours, mins })
      : t.pt("runtime", "%{hours}h", { hours });
  }
  return mins > 0
    ? t.pt("runtime", "%{mins}m", { mins })
    : t.pt("runtime", "%{secs}s", { secs: seconds });
}

/** `MydiaWeb.DateTimeFormat.format(dt, :datetime, display)`: `Dec 17, 2026, 4:00 AM`. */
export function formatDisplayDateTime(
  iso: string | null | undefined,
  display: TimeDisplay,
): string {
  const parts = displayParts(iso, display);
  return parts ? `${parts.date}, ${parts.time}` : "—";
}

/** `MydiaWeb.DateTimeFormat.format(dt, :time, display)`: `4:00 AM`. */
export function formatDisplayTime(iso: string, display: TimeDisplay): string {
  return displayParts(iso, display)?.time ?? "—";
}

function displayParts(iso: string | null | undefined, display: TimeDisplay) {
  if (!iso) {
    return null;
  }
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return null;
  }
  const parts = Object.fromEntries(
    new Intl.DateTimeFormat("en-US", {
      timeZone: display.timeZone,
      month: "short",
      day: "numeric",
      year: "numeric",
      hour: "numeric",
      minute: "2-digit",
      hourCycle: display.clock === "h12" ? "h12" : "h23",
    })
      .formatToParts(date)
      .map((p) => [p.type, p.value]),
  );
  const hour = display.clock === "h12" ? parts.hour : String(parts.hour).padStart(2, "0");
  const time =
    display.clock === "h12"
      ? `${hour}:${parts.minute} ${parts.dayPeriod}`
      : `${hour}:${parts.minute}`;
  return { date: `${parts.month} ${parts.day}, ${parts.year}`, time };
}

/** `DownloadsLive.Format.format_relative_time/2`: "5m ago", falling back to `Dec 17` after a week. */
export function formatRelativeTime(t: Translate, iso: string, display: TimeDisplay): string {
  const date = new Date(iso);
  const diff = Math.floor((Date.now() - date.getTime()) / 1000);
  if (diff < 60) {
    return t("just now");
  }
  if (diff < 3600) {
    return t("%{count}m ago", { count: Math.floor(diff / 60) });
  }
  if (diff < 86400) {
    return t("%{count}h ago", { count: Math.floor(diff / 3600) });
  }
  if (diff < 604800) {
    return t("%{count}d ago", { count: Math.floor(diff / 86400) });
  }
  return new Intl.DateTimeFormat("en-US", {
    timeZone: display.timeZone,
    month: "short",
    day: "numeric",
  }).format(date);
}

/** `DownloadsLive.Messages.get_episode_details/1`: "S01E02 - Title", or the season a pack's release title names. */
export function episodeDetails(t: Translate, download: DownloadView): string | null {
  if (
    download.episode_id != null &&
    download.episode_season != null &&
    download.episode_number != null
  ) {
    const id = `S${String(download.episode_season).padStart(2, "0")}E${String(download.episode_number).padStart(2, "0")}`;
    return download.episode_title ? `${id} - ${download.episode_title}` : id;
  }
  if (download.media_type !== "tv_show") {
    return null;
  }
  const season =
    /\.S(\d{1,2})(?:\.|E|$)/i.exec(download.title) ?? /Season[\s.]+(\d{1,2})/i.exec(download.title);
  if (season) {
    return t.pt("tv", "Season %{season}", { season: Number(season[1]) });
  }
  if (/(Complete|Series|Collection)/i.test(download.title)) {
    return t("Complete Series");
  }
  return null;
}

/** `Hdr.from_release_token/1` read back as `Hdr.display/1` prints it. */
const HDR_LABELS: Record<string, string> = {
  dv: "Dolby Vision",
  dovi: "Dolby Vision",
  dolbyvision: "Dolby Vision",
  "hdr10+": "HDR10+",
  hdr10plus: "HDR10+",
  hdr10: "HDR10",
  hdr: "HDR10",
  hlg: "HLG",
};

/**
 * A download's `metadata.quality` as text (`Quality.format/1`): a grab stores
 * the parsed release quality, an adopted torrent only its resolution.
 */
export function formatQuality(value: unknown): string | null {
  if (typeof value === "string") {
    return value || null;
  }
  if (!value || typeof value !== "object") {
    return null;
  }
  const quality = value as Record<string, unknown>;
  const hdr = String(quality.hdr_format ?? "")
    .toLowerCase()
    .replace(/[\s._-]/g, "");
  const parts = [
    quality.resolution,
    quality.source,
    quality.codec,
    quality.audio,
    quality.dolby_vision === true ? "Dolby Vision" : HDR_LABELS[hdr],
    quality.proper === true ? "PROPER" : null,
    quality.repack === true ? "REPACK" : null,
  ];
  return parts.filter((part) => typeof part === "string" && part !== "").join(" ") || null;
}

/** `ListView.display_title/1`: the library title when known, else the release title. */
export function displayTitle(download: DownloadView): string {
  return download.media_title ?? download.title;
}

/** `Index.status_dot_class/1` and `row_status_dot_class/2`. */
export function rowStatusDotClass(download: DownloadView): string {
  const issue = importIssue(download);
  if (issue === "failed") {
    return "status-error";
  }
  if (issue === "retrying") {
    return "status-warning";
  }
  if (softStalled(download)) {
    return "status-warning";
  }
  const status = importedSeedingStatus(download) ?? download.status;
  if (["downloading", "seeding", "completed", "imported"].includes(status)) {
    return "status-success";
  }
  if (["failed", "missing"].includes(status)) {
    return "status-error";
  }
  if (["cancelled", "stalled", "paused"].includes(status)) {
    return "status-warning";
  }
  if (["checking", "queued"].includes(status)) {
    return "status-info";
  }
  return "status-neutral";
}

/** `Format.format_protocol/1`. */
export function formatProtocol(value: unknown): string | null {
  if (value === "nzb") {
    return "Usenet";
  }
  if (value === "torrent") {
    return "Torrent";
  }
  return null;
}

/** `DownloadsLive.Format.format_next_retry/1`. */
export function formatNextRetry(t: Translate, iso: string): string {
  const diff = Math.floor((new Date(iso).getTime() - Date.now()) / 1000);
  if (diff < 0) {
    return t("Retrying soon...");
  }
  if (diff < 60) {
    return t("in %{count}s", { count: diff });
  }
  if (diff < 3600) {
    return t("in %{count}m", { count: Math.floor(diff / 60) });
  }
  if (diff < 86400) {
    return t("in %{count}h", { count: Math.floor(diff / 3600) });
  }
  return t("in %{count}d", { count: Math.floor(diff / 86400) });
}

/** Status label from `DownloadsLive.ListView.status_label/1`. */
export function statusLabel(t: Translate, status: string): string {
  switch (status) {
    case "downloading":
      return t.pt("download", "Downloading");
    case "stalled":
      return t.pt("download", "Stalled");
    case "paused":
      return t.pt("download", "Paused");
    case "queued":
      return t.pt("download", "Queued");
    case "importing":
      return t.pt("download", "Importing");
    case "seeding":
      return t.pt("download", "Seeding");
    case "checking":
      return t.pt("download", "Checking");
    case "completed":
      return t.pt("download", "Completed");
    case "failed":
      return t.pt("download", "Failed");
    case "cancelled":
      return t.pt("download", "Cancelled");
    case "missing":
      return t.pt("download", "Missing");
    case "imported":
      return t.pt("download", "Imported");
    case "grabbing":
      return t.pt("download", "Grabbing…");
    default:
      return status ? status.charAt(0).toUpperCase() + status.slice(1) : status;
  }
}

const TORRENT_STATUSES = [
  "downloading",
  "seeding",
  "paused",
  "queued",
  "stalled",
  "completed",
  "checking",
];

/** `ListView.torrent_status_label/1`: a state Mydia has no word for is shown as the client reports it. */
export function torrentStatusLabel(t: Translate, status: string): string {
  return TORRENT_STATUSES.includes(status) ? statusLabel(t, status) : status;
}

/** `ListView.stall_elapsed_seconds/1`: how long the download has not moved a byte. */
export function stallElapsedSeconds(download: DownloadView): number {
  const since = download.last_progress_at ?? download.stalled_since;
  return since ? (Date.now() - new Date(since).getTime()) / 1000 : 0;
}

/** What happens to a stalled download, and when (`index.html.heex`'s soft-stall row). */
export function stallNotice(t: Translate, download: DownloadView): string {
  const duration = formatDuration(t, stallElapsedSeconds(download));
  if (download.auto_reject_capped) {
    return t(
      "No progress for %{duration}. Mydia has stopped replacing stalled releases for this title. Cancelling will block this release.",
      { duration },
    );
  }
  if (!download.stall_deadline_at) {
    return t("No progress for %{duration}.", { duration });
  }
  return t(
    "No progress for %{duration}. If nothing changes in the next %{remaining}, Mydia will remove it and search for a different release.",
    {
      duration,
      remaining: formatDuration(
        t,
        (new Date(download.stall_deadline_at).getTime() - Date.now()) / 1000,
      ),
    },
  );
}

export function statusBadgeClass(status: string): string {
  switch (status) {
    case "completed":
    case "seeding":
    case "imported":
      return "badge-success";
    case "failed":
    case "missing":
      return "badge-error";
    case "cancelled":
    case "paused":
    case "stalled":
      return "badge-warning";
    case "downloading":
      return "badge-primary";
    case "checking":
    case "queued":
      return "badge-info";
    default:
      return "badge-ghost";
  }
}

export function softStalled(download: DownloadView): boolean {
  return download.status === "downloading" && download.stalled_since != null;
}

/** Whether an imported torrent still in its client uploads or was stopped; null for every other row. */
export function importedSeedingStatus(download: DownloadView): "seeding" | "paused" | null {
  if (!download.imported_seeding) {
    return null;
  }
  return download.imported_seeding.paused ? "paused" : "seeding";
}

export function rowState(download: DownloadView): string | null {
  const seeding = importedSeedingStatus(download);
  if (seeding) {
    return seeding;
  }
  if (softStalled(download)) {
    return "stalled";
  }
  if (download.status === "downloading") {
    return "downloading";
  }
  if (download.status === "paused") {
    return "paused";
  }
  if (["queued", "checking", "grabbing"].includes(download.status)) {
    return "queued";
  }
  if (["seeding", "completed"].includes(download.status) && download.imported_at == null) {
    return "importing";
  }
  return null;
}

export type ImportIssue = "failed" | "retrying" | null;

/** `DownloadsLive.ListView.import_issue/1`. */
export function importIssue(download: DownloadView): ImportIssue {
  if (download.imported_at != null) {
    return null;
  }
  if (download.import_failed_at == null && download.import_last_error == null) {
    return null;
  }
  return download.import_next_retry_at != null ? "retrying" : "failed";
}

export function importIssueLabel(t: Translate, issue: "failed" | "retrying"): string {
  return issue === "failed" ? t("Import failed") : t("Import retrying");
}

/** Effective badge status: soft stall replaces downloading; import failures stay visible separately. */
export function displayStatus(
  t: Translate,
  download: DownloadView,
): { status: string; label: string; badgeClass: string } {
  if (softStalled(download)) {
    return {
      status: "stalled",
      label: t.pt("download", "Stalled"),
      badgeClass: statusBadgeClass("stalled"),
    };
  }
  const status = importedSeedingStatus(download) ?? download.status;
  return {
    status,
    label: statusLabel(t, status),
    badgeClass: statusBadgeClass(status),
  };
}

export function isRemoving(download: DownloadView): boolean {
  return download.removal_requested_at != null;
}

export function healthLabel(t: Translate, health: HealthResult): string {
  switch (health.status) {
    case "healthy":
      return t("Healthy");
    case "unhealthy":
      return t("Unhealthy");
    case "unknown":
      return t("Unknown");
    case "disabled":
      return t("Disabled");
    default:
      return health.status;
  }
}

export function healthBadgeClass(status: string): string {
  switch (status) {
    case "healthy":
      return "badge-success";
    case "unhealthy":
      return "badge-error";
    case "disabled":
      return "badge-ghost";
    default:
      return "badge-ghost";
  }
}

export function healthDetails(health: HealthResult): Record<string, unknown> {
  return health.details && typeof health.details === "object"
    ? (health.details as Record<string, unknown>)
    : {};
}

/** `FailureCategory.label/1` + `StatusLabels.failure_category/1`. */
export function failureReasonLabel(t: Translate, slug: string): string {
  switch (slug) {
    case "":
    case "client_reported_failure":
      return t.pt("failure reason", "client reported failure");
    case "no_peers":
      return t.pt("failure reason", "no peers");
    case "missing_files":
      return t.pt("failure reason", "missing files");
    case "rejected_content":
      return t.pt("failure reason", "rejected content");
    case "provider_error":
      return t.pt("failure reason", "provider error");
    default:
      return slug.replaceAll("_", " ");
  }
}

export function summaryOf(rows: DownloadView[]) {
  let downloadSpeed = 0;
  let uploadSpeed = 0;
  let remainingBytes = 0;
  let etaSeconds: number | null = null;
  let stalled = 0;
  for (const row of rows) {
    downloadSpeed += row.download_speed ?? 0;
    uploadSpeed += row.upload_speed ?? 0;
    if (row.size > 0) {
      remainingBytes += Math.max(row.size - (row.downloaded ?? 0), 0);
    }
    if (softStalled(row)) {
      stalled += 1;
    }
    if (row.status === "downloading" && typeof row.eta === "number" && row.eta >= 0) {
      etaSeconds = etaSeconds === null ? row.eta : Math.max(etaSeconds, row.eta);
    }
  }
  return { active: rows.length, stalled, downloadSpeed, uploadSpeed, remainingBytes, etaSeconds };
}

/** An imported download that is still in its client, whether it seeds or not. */
export function importedInClient(download: DownloadView): boolean {
  return download.imported_at != null && download.in_client === true;
}

/** A past import with no torrent in a client and nothing left to resolve, which may leave the history. */
export function removableFromHistory(download: DownloadView): boolean {
  const gone =
    download.in_client === false ||
    (download.in_client == null && download.client_config_state !== "present");
  const unresolved =
    download.match_status === "unresolved_files" ||
    (download.import_failed_at ?? download.removal_error ?? download.removal_requested_at) != null;
  return gone && !unresolved;
}

/** An imported download whose configured client did not answer, so whether it is still there is unknown. */
export function importedClientSilent(download: DownloadView): boolean {
  return (
    download.imported_at != null &&
    download.in_client == null &&
    download.client_config_state === "present"
  );
}

export function externalProviderLabel(provider: unknown): string {
  switch (provider) {
    case "real_debrid":
      return "Real-Debrid";
    case "all_debrid":
      return "AllDebrid";
    case "premiumize":
      return "Premiumize";
    case "tor_box":
      return "TorBox";
    default:
      return typeof provider === "string" && provider ? provider : "";
  }
}
