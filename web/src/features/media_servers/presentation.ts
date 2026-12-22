import { getLocale, pt } from "../../i18n";
import type { HealthView, SyncRunView } from "./api";

export type Translate = (msgid: string, vars?: Record<string, string | number>) => string;

export function formatDateTime(iso: string | null | undefined): string {
  if (!iso) {
    return "—";
  }
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) {
    return "—";
  }
  try {
    return new Intl.DateTimeFormat(getLocale().replace("_", "-"), {
      dateStyle: "medium",
      timeStyle: "short",
    }).format(date);
  } catch {
    return date.toLocaleString();
  }
}

export function serverTypeLabel(type: string): string {
  if (type === "jellyfin") {
    return "Jellyfin";
  }
  return type ? type.charAt(0).toUpperCase() + type.slice(1) : type;
}

export function healthStatusLabel(_t: Translate, status: string): string {
  switch (status) {
    case "healthy":
      return pt("health status", "Healthy");
    case "unhealthy":
      return pt("health status", "Unhealthy");
    case "disabled":
      return pt("health status", "Disabled");
    default:
      return pt("health status", "Unknown");
  }
}

export function healthStatusClass(status: string): string {
  switch (status) {
    case "healthy":
      return "badge-success";
    case "unhealthy":
      return "badge-error";
    default:
      return "badge-ghost";
  }
}

export function healthOf(map: Record<string, HealthView> | undefined, id: string): HealthView {
  return map?.[id] ?? { status: "unknown", details: {} };
}

export function skipReasonLabel(t: Translate, reason: string): string {
  switch (reason) {
    case "server_disabled":
      return t("Server is disabled");
    case "sync_disabled":
      return t("Watched sync is off");
    case "unsupported_provider":
      return t("Watched sync not supported");
    case "no_user_mapping":
      return t("No users linked yet");
    case "seeding_links":
      return t("Linking accounts to Mydia users");
    case "no_matching_users":
      return t("Nothing new to link");
    case "link_seeding_failed":
      return t("Could not reach the server to link users");
    case "all_mappings_paused":
      return t("Every mapping is paused");
    case "no_token":
      return t("No API token configured");
    case "link_user_mismatch":
      return t("A user mapping points at the wrong account");
    case "link_identity_missing":
      return t("A user mapping is incomplete");
    case "link_not_found":
      return t("The user mapping was deleted");
    case "missing_user_token":
      return t("A user mapping has no token");
    case "missing_remote_user_id":
      return t("A user mapping names no account");
    default:
      return t("Skipped: %{reason}", { reason });
  }
}

export function humanizeSkip(t: Translate, reason: string): string {
  switch (reason) {
    case "server_disabled":
      return t("This server is disabled, so sync did not run.");
    case "sync_disabled":
      return t("Watched sync is turned off for this server.");
    case "unsupported_provider":
      return t("This server type does not support watched sync.");
    case "no_user_mapping":
      return t("No Mydia users are mapped to accounts on this server. Press Accounts to map them.");
    case "all_mappings_paused":
      return t(
        "Every user mapping on this server was paused, so there was nobody to sync. Press Accounts to review them.",
      );
    case "seeding_links":
      return t(
        "Linking this server's accounts to Mydia users. Sync runs again once that finishes.",
      );
    case "no_matching_users":
      return t(
        "Nothing new was linked. Either no account matched a Mydia username, or the ones that did are already mapped. Press Accounts to check.",
      );
    case "link_seeding_failed":
      return t("Could not reach the server to link users. This retries on the next run.");
    case "no_token":
      return t("This server has no API token, so sync could not authenticate. Add one and save.");
    case "link_user_mismatch":
      return t("A user mapping points at the wrong account. Press Accounts to fix it.");
    case "link_identity_missing":
      return t("A user mapping is missing its account on this server. Press Accounts to fix it.");
    case "link_not_found":
      return t(
        "The user mapping used for this run was deleted. Press Accounts to map the user again.",
      );
    case "missing_user_token":
      return t(
        "A user mapping has no token of its own, so the sync would have read the server owner's account. Press Accounts and save the mapping again to mint one.",
      );
    case "missing_remote_user_id":
      return t("A user mapping does not name an account on this server. Press Accounts to fix it.");
    default:
      return reason;
  }
}

export function runCounts(run: SyncRunView): { imported: number; exported: number } {
  const counts =
    run.counts && typeof run.counts === "object" ? (run.counts as Record<string, unknown>) : {};
  const num = (key: string) => {
    const value = counts[key];
    return typeof value === "number" ? value : 0;
  };
  return { imported: num("imported"), exported: num("exported") };
}

export function runLabel(t: Translate, run: SyncRunView): string {
  if (run.status === "skipped" && run.skip_reason) {
    return skipReasonLabel(t, run.skip_reason);
  }
  if (run.status === "skipped") {
    return t("Skipped");
  }
  if (run.status === "ok") {
    const { imported, exported } = runCounts(run);
    return t("Synced %{imported} in, %{exported} out", { imported, exported });
  }
  return pt("download", "Failed");
}

export function runStatusBadgeClass(status: string): string {
  switch (status) {
    case "ok":
      return "badge-success";
    case "error":
      return "badge-error";
    case "skipped":
      return "badge-warning";
    case "partial":
      return "badge-warning";
    default:
      return "badge-ghost";
  }
}

export function watchSyncEnabled(settings: unknown): boolean {
  if (!settings || typeof settings !== "object") {
    return false;
  }
  const value = (settings as Record<string, unknown>).sync_watched;
  return value === true || value === "true";
}

export function watchSyncDirection(settings: unknown): string {
  if (settings && typeof settings === "object") {
    const value = (settings as Record<string, unknown>).sync_watched_direction;
    if (typeof value === "string" && value) {
      return value;
    }
  }
  return "bidirectional";
}

export function lastSyncedAt(settings: unknown): string | null {
  if (settings && typeof settings === "object") {
    const value = (settings as Record<string, unknown>).last_watched_sync_at;
    if (typeof value === "string" && value) {
      return value;
    }
  }
  return null;
}

export function userDisplayLabel(user: {
  display_name?: string | null;
  username?: string | null;
  email?: string | null;
}): string {
  return user.display_name || user.username || user.email || "";
}
