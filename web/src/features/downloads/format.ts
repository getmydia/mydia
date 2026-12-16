import { type npt, type nt, type pt, type t as translate, getLocale } from "../../i18n";
import type { DownloadView, HealthResult } from "./api";

export type Translate = typeof translate & {
  pt: typeof pt;
  nt: typeof nt;
  npt: typeof npt;
};

function roundFloat(value: number, digits = 2): string {
  return String(Math.round(value * 10 ** digits) / 10 ** digits);
}

/** `MydiaWeb.Formatters.format_file_size/1`. */
export function formatFileSize(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined) return "—";
  if (bytes >= 1_099_511_627_776) return `${roundFloat(bytes / 1_099_511_627_776)} TB`;
  if (bytes >= 1_073_741_824) return `${roundFloat(bytes / 1_073_741_824)} GB`;
  if (bytes >= 1_048_576) return `${roundFloat(bytes / 1_048_576)} MB`;
  if (bytes >= 1024) return `${roundFloat(bytes / 1024)} KB`;
  return `${bytes} B`;
}

/** `DownloadsLive.Format.format_speed/1`. */
export function formatSpeed(bytesPerSecond: number | null | undefined): string {
  if (bytesPerSecond === null || bytesPerSecond === undefined) return "—";
  if (bytesPerSecond >= 1_048_576) return `${roundFloat(bytesPerSecond / 1_048_576)} MB/s`;
  if (bytesPerSecond >= 1024) return `${roundFloat(bytesPerSecond / 1024)} KB/s`;
  return `${bytesPerSecond} B/s`;
}

/** `DownloadsLive.Format.format_eta/1` for an ETA in seconds. */
export function formatEta(t: Translate, seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined) return "—";
  if (seconds < 0) return t.pt("eta", "Now");
  if (seconds < 60) return t("%{count}s", { count: seconds });
  if (seconds < 3600) return t("%{count}m", { count: Math.floor(seconds / 60) });
  if (seconds < 86400) return t("%{count}h", { count: Math.floor(seconds / 3600) });
  return t("%{count}d", { count: Math.floor(seconds / 86400) });
}

export function progressValue(progress: number | null | undefined): number {
  if (!progress || !Number.isFinite(progress)) return 0;
  return Math.max(0, Math.min(100, progress));
}

/** `MydiaWeb.Formatters.format_progress/1`: one decimal place. */
export function formatProgress(progress: number | null | undefined): string {
  return progressValue(progress).toFixed(1);
}

export function formatRatio(ratio: number | null | undefined): string {
  if (ratio === null || ratio === undefined) return "0.00";
  return ratio.toFixed(2);
}

export function formatDuration(t: Translate, totalSeconds: number): string {
  const seconds = Math.max(0, Math.floor(totalSeconds));
  const days = Math.floor(seconds / 86400);
  const hours = Math.floor((seconds % 86400) / 3600);
  const minutes = Math.floor((seconds % 3600) / 60);
  function unit(count: number, one: string, many: string) {
    return t.nt(`%{count} ${one}`, `%{count} ${many}`, count, { count });
  }
  if (days > 0) return `${unit(days, "day", "days")} ${unit(hours, "hour", "hours")}`;
  if (hours > 0) return `${unit(hours, "hour", "hours")} ${unit(minutes, "minute", "minutes")}`;
  if (minutes > 0) return unit(minutes, "minute", "minutes");
  return unit(seconds, "second", "seconds");
}

/** Relative time helpers (`format_relative_time/2`, `format_date_time/2`). */
export function formatDateTime(iso: string | null | undefined): string {
  if (!iso) return "—";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "—";
  try {
    return new Intl.DateTimeFormat(getLocale().replace("_", "-"), {
      dateStyle: "medium",
      timeStyle: "short",
    }).format(date);
  } catch {
    return date.toLocaleString();
  }
}

/** `DownloadsLive.Format.format_next_retry/1`. */
export function formatNextRetry(t: Translate, iso: string): string {
  const diff = Math.floor((new Date(iso).getTime() - Date.now()) / 1000);
  if (diff < 0) return t("Retrying soon...");
  if (diff < 60) return t("in %{count}s", { count: diff });
  if (diff < 3600) return t("in %{count}m", { count: Math.floor(diff / 60) });
  if (diff < 86400) return t("in %{count}h", { count: Math.floor(diff / 3600) });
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

export function rowState(download: DownloadView): string | null {
  if (softStalled(download)) return "stalled";
  if (download.status === "downloading") return "downloading";
  if (download.status === "paused") return "paused";
  if (["queued", "checking", "grabbing"].includes(download.status)) return "queued";
  if (["seeding", "completed"].includes(download.status) && download.imported_at == null) return "importing";
  return null;
}

export type ImportIssue = "failed" | "retrying" | null;

/** `DownloadsLive.ListView.import_issue/1`. */
export function importIssue(download: DownloadView): ImportIssue {
  if (download.imported_at != null) return null;
  if (download.import_failed_at == null && download.import_last_error == null) return null;
  return download.import_next_retry_at != null ? "retrying" : "failed";
}

export function importIssueLabel(t: Translate, issue: "failed" | "retrying"): string {
  return issue === "failed" ? t("Import failed") : t("Import retrying");
}

/** Effective badge status: soft stall replaces downloading; import failures stay visible separately. */
export function displayStatus(t: Translate, download: DownloadView): { status: string; label: string; badgeClass: string } {
  if (softStalled(download)) {
    return {
      status: "stalled",
      label: t.pt("download", "Stalled"),
      badgeClass: statusBadgeClass("stalled"),
    };
  }
  return {
    status: download.status,
    label: statusLabel(t, download.status),
    badgeClass: statusBadgeClass(download.status),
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
  return health.details && typeof health.details === "object" ? (health.details as Record<string, unknown>) : {};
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
    default: {
      const words = slug.replaceAll("_", " ");
      return words ? words.charAt(0).toUpperCase() + words.slice(1) : slug;
    }
  }
}

export function redactUrl(url: string): string {
  try {
    const parsed = new URL(url);
    for (const key of [...parsed.searchParams.keys()]) {
      if (/key|pass|token|secret|auth/i.test(key)) parsed.searchParams.set(key, "REDACTED");
    }
    if (parsed.username || parsed.password) {
      parsed.username = "";
      parsed.password = "";
    }
    return parsed.toString();
  } catch {
    return url;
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
    if (row.size > 0) remainingBytes += Math.max(row.size - (row.downloaded ?? 0), 0);
    if (softStalled(row)) stalled += 1;
    if (row.status === "downloading" && typeof row.eta === "number" && row.eta >= 0) {
      etaSeconds = etaSeconds === null ? row.eta : Math.max(etaSeconds, row.eta);
    }
  }
  return { active: rows.length, stalled, downloadSpeed, uploadSpeed, remainingBytes, etaSeconds };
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
