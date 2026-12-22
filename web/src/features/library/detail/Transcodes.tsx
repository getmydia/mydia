import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { registerEventInvalidations } from "../../../app/events";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import { HeroIcon } from "../HeroIcon";
import { useItemData } from "./itemData";
import type { MediaFile } from "./model";

export type Transcode = components["schemas"]["Transcode"];
export type Resolution = components["schemas"]["TranscodeResolution"];

const transcodesKey = ["item-transcodes"];
registerEventInvalidations("streaming.job_updated", [transcodesKey]);

const HEIGHTS: [Resolution, number][] = [
  ["1080p", 1080],
  ["720p", 720],
  ["480p", 480],
];

/** `DownloadService.parse_resolution_height/1`; an unknown one counts as 1080p. */
function sourceHeight(resolution: string | null | undefined): number {
  const named: Record<string, number> = { "4K": 2160, "2160p": 2160, "720p": 720, "480p": 480 };
  const size = /\d+x(\d+)/.exec(resolution ?? "")?.[1];
  return named[resolution ?? ""] ?? (size ? Number(size) : 1080);
}

/** Resolutions up to the file's own that have no job yet (`available_transcode_resolutions/2`). */
export function availableResolutions(file: MediaFile, jobs: Transcode[]): Resolution[] {
  const height = sourceHeight(file.resolution);
  return HEIGHTS.filter(
    ([resolution, h]) => h <= height && !jobs.some((job) => job.resolution === resolution),
  ).map(([resolution]) => resolution);
}

/** The item's transcode jobs, and starting and cancelling one. */
export function useTranscodes(itemId: string, enabled: boolean) {
  const t = useT();
  const queryClient = useQueryClient();
  const reload = () => void queryClient.invalidateQueries({ queryKey: transcodesKey });
  const reason = (error: unknown) => {
    const body = (error as { error?: unknown } | undefined)?.error;
    const message = (body as { message?: unknown } | undefined)?.message ?? body;
    return typeof message === "string" ? message : t("An error occurred");
  };
  const { data } = useQuery({
    queryKey: [...transcodesKey, itemId],
    enabled,
    queryFn: async () => {
      const { data, response } = await api.GET("/api/v1/streaming/items/{id}/transcodes", {
        params: { path: { id: itemId } },
      });
      // No player, no transcodes: the routes answer 404 then.
      return response.ok && data ? data.transcodes : [];
    },
  });
  const { mutate: start } = useMutation({
    mutationFn: async ({ file, resolution }: { file: MediaFile; resolution: Resolution }) => {
      const { error, response } = await api.POST("/api/v1/streaming/files/{id}/transcodes", {
        params: { path: { id: file.id } },
        body: { resolution },
      });
      if (response.ok) {
        flash("info", t("Pre-transcode started for %{resolution}", { resolution }));
      } else if (response.status === 404) {
        flash("error", t("Media file not found"));
      } else {
        flash("error", t("Failed to start pre-transcode: %{reason}", { reason: reason(error) }));
      }
    },
    onSettled: reload,
  });
  const { mutate: cancel } = useMutation({
    mutationFn: async (job: Transcode) => {
      const { error, response } = await api.DELETE("/api/v1/download/job/{job_id}", {
        params: { path: { job_id: job.job_id } },
      });
      if (response.ok) {
        flash("info", t("Transcode cancelled"));
      } else {
        flash("error", t("Failed to cancel: %{reason}", { reason: reason(error) }));
      }
    },
    onSettled: reload,
  });
  return { transcodes: data ?? [], start, cancel };
}

const BADGE: Record<string, string> = {
  ready: "badge-success",
  transcoding: "badge-warning",
  pending: "badge-info",
  failed: "badge-error",
};

/** `TranscodeComponents.transcode_badge/1` for each job of a file. */
export function TranscodeBadges({ file, className = "" }: { file: MediaFile; className?: string }) {
  const t = useT();
  const { transcodes, cancelTranscode } = useItemData();
  const jobs = transcodes.filter((job) => job.media_file_id === file.id);
  if (jobs.length === 0) {
    return null;
  }
  return (
    <div id={`transcodes-${file.id}`} className={`flex flex-wrap items-center gap-2 ${className}`}>
      {jobs.map((job) => {
        const { resolution } = job;
        return (
          <div
            key={job.job_id}
            className={`badge badge-sm gap-1 ${BADGE[job.status] ?? "badge-ghost"}`}
          >
            {job.status === "ready" && (
              <>
                <HeroIcon name="check-circle-mini" className="h-3 w-3" /> {resolution}
              </>
            )}
            {job.status === "transcoding" && (
              <>
                <span className="loading loading-spinner loading-xs" />
                {resolution} {Math.round(job.progress * 100)}%
              </>
            )}
            {job.status === "pending" && (
              <>
                <HeroIcon name="clock" className="h-3 w-3" />{" "}
                {t("%{resolution} queued", { resolution })}
              </>
            )}
            {job.status === "failed" && (
              <>
                <HeroIcon name="exclamation-triangle-mini" className="h-3 w-3" />{" "}
                {t("%{resolution} failed", { resolution })}
              </>
            )}
            {!(job.status in BADGE) && resolution}
            {cancelTranscode && (job.status === "pending" || job.status === "transcoding") && (
              <button
                type="button"
                className="btn btn-circle btn-ghost btn-xs -me-1 size-4 hover:text-error"
                title={t("Cancel transcode")}
                aria-label={t("Cancel transcode")}
                onClick={() => cancelTranscode(job)}
              >
                <HeroIcon name="x-mark-mini" className="h-3 w-3" />
              </button>
            )}
          </div>
        );
      })}
    </div>
  );
}
