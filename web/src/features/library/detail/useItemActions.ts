import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { useEventPayload } from "../../../app/events";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import type { Detail } from "./model";
import { answer, errorCode, useRefreshLibrary } from "./request";

type T = ReturnType<typeof useT>;
type Finished = components["schemas"]["ItemActionFinished"];
type Rescanned = Extract<components["schemas"]["ItemActionOutcome"], { result: "rescanned" }>;

/** `RescanResults.rescan_flash_message/3`. */
function rescanMessage(t: T, season: number | null, r: Rescanned): string {
  const parts = [t.nt("Found %{count} new file", "Found %{count} new files", r.found)];
  if (r.trashed > 0) {
    parts.push(t.nt("moved %{count} file to trash", "moved %{count} files to trash", r.trashed));
  }
  if (r.staged > 0) {
    parts.push(
      t.nt(
        "sent %{count} file to Import for review",
        "sent %{count} files to Import for review",
        r.staged,
      ),
    );
  }
  parts.push(
    t.nt(
      "refreshed metadata for %{count} file",
      "refreshed metadata for %{count} files",
      r.refreshed,
    ),
  );
  if (r.errors > 0) {
    parts.push(t.nt("%{count} error", "%{count} errors", r.errors));
  }
  const details = parts.join(", ");
  return season === null
    ? t("Re-scan complete! %{details}", { details })
    : t("Season %{number} re-scan complete! %{details}", { number: season, details });
}

function failureMessage(t: T, item: Detail, { action, season, outcome }: Finished): string {
  const reason = outcome.result === "failed" ? outcome.reason : "";
  if (action === "refresh") {
    return reason === "missing_provider_id"
      ? t("Cannot refresh: Missing provider ID (TMDB/TVDB)")
      : t("Failed to refresh metadata: %{reason}", { reason });
  }
  if (reason === "no_files_on_disk") {
    return t(
      "None of this item's folders were found on disk. Run a library scan to find files that were moved or renamed.",
    );
  }
  if (season != null) {
    return reason === "no_media_files"
      ? t(
          "No existing media files found for season %{number}. Please import at least one file first.",
          { number: season },
        )
      : t("Failed to re-scan season %{number}: %{reason}", { number: season, reason });
  }
  if (reason === "no_media_files") {
    return t("No existing media files found. Please import at least one file first.");
  }
  return item.type === "tv_show"
    ? t("Failed to re-scan series: %{reason}", { reason })
    : t("Failed to re-scan movie: %{reason}", { reason });
}

/**
 * Refresh metadata and re-scan files. Both go on in the server after the
 * request is answered; the outcome comes back as an event. `onReidentify`:
 * the show's library uses another provider, on which it has to be picked.
 */
export function useItemActions(item: Detail, onReidentify: (provider: string) => void) {
  const t = useT();
  const reload = useRefreshLibrary();
  const [running, setRunning] = useState<{ action: string; season: number | null } | null>(null);
  const path = { id: item.id };

  useEventPayload("metadata.item_action_finished", (payload) => {
    const done = payload as Finished;
    if (done.media_item_id !== item.id) {
      return;
    }
    setRunning(null);
    reload();
    const { outcome } = done;
    if (outcome.result === "refreshed") {
      flash(
        "info",
        outcome.ambiguous
          ? t(
              "Metadata refreshed (provider re-identification skipped: this show's files span libraries with different sources)",
            )
          : t("Metadata refreshed"),
      );
    } else if (outcome.result === "rescanned") {
      flash("info", rescanMessage(t, done.season ?? null, outcome));
    } else if (outcome.result === "reidentify") {
      onReidentify(outcome.provider);
    } else {
      flash("error", failureMessage(t, item, done));
    }
  });

  const onError = (e: unknown) => {
    setRunning(null);
    flash(
      "error",
      errorCode(e) === "already_running"
        ? t("This item is already being refreshed or re-scanned")
        : t("An error occurred"),
    );
  };
  const refresh = useMutation({
    mutationFn: () => answer(api.POST("/api/v1/metadata/items/{id}/refresh", { params: { path } })),
    onMutate: () => setRunning({ action: "refresh", season: null }),
    onError,
  });
  const rescan = useMutation({
    mutationFn: (season: number | null) =>
      answer(
        api.POST("/api/v1/metadata/items/{id}/rescan", { params: { path }, body: { season } }),
      ),
    onMutate: (season) => {
      setRunning({ action: "rescan", season });
      flash(
        "info",
        season !== null
          ? t("Re-scanning season %{number}: discovering new files and refreshing metadata...", {
              number: season,
            })
          : item.type === "tv_show"
            ? t("Re-scanning series: discovering new files and refreshing metadata...")
            : t("Re-scanning movie: discovering new files and refreshing metadata..."),
      );
    },
    onError,
  });
  return {
    running,
    refresh: () => refresh.mutate(),
    rescan: (season: number | null = null) => rescan.mutate(season),
  };
}
