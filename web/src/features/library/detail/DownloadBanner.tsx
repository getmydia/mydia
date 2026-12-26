import { useMutation } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import type { CSSProperties } from "react";
import { api } from "../../../api/client";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import { serverText } from "../../../i18n/serverMessages";
import { formatEta, statusLabel } from "../../downloads/format";
import { HeroIcon } from "../HeroIcon";
import { type DownloadSummary, grabStatus, type ItemDownload, type SummaryItem } from "./downloads";
import { type Detail, relativeShort, type T } from "./model";
import { useRefreshLibrary } from "./request";

/** Labels shown before the rest fold into "+N more". */
const VISIBLE = 6;
// daisyUI draws only the arc; the inset shadow is the track under it.
const TRACK =
  "[box-shadow:inset_0_0_0_var(--thickness)_color-mix(in_oklab,currentColor_20%,transparent)]";

const ringColor = (status: string | null) => (status === "paused" ? "text-warning" : "text-info");
const ringStyle = (percent: number, size: string, thickness: string) =>
  ({ "--value": percent, "--size": size, "--thickness": thickness }) as CSSProperties;
const two = (n: number) => String(n).padStart(2, "0");

function itemLabel(t: T, item: SummaryItem): string {
  if (item.kind === "episode" && item.season !== undefined && item.episode !== undefined) {
    return t.pt("tv", "S%{season}E%{episode}", {
      season: two(item.season),
      episode: two(item.episode),
    });
  }
  return item.kind === "season_pack"
    ? t("Season %{number}", { number: item.season ?? 0 })
    : item.download.title;
}

function heading(t: T, item: Detail, summary: DownloadSummary): string {
  if (item.type === "movie") {
    return t("Downloading");
  }
  return summary.byEpisode.size === 0
    ? t.nt("%{count} download in progress", "%{count} downloads in progress", summary.items.length)
    : t.nt("Downloading %{count} episode", "Downloading %{count} episodes", summary.byEpisode.size);
}

/** `DownloadComponents.active_download_banner/1`: what is downloading and how far it is. */
function ActiveDownloads({ item, summary }: { item: Detail; summary: DownloadSummary }) {
  const t = useT();
  const percent = Math.round(summary.progress);
  const visible = summary.items.slice(0, VISIBLE);
  const hidden = summary.items.length - visible.length;
  const more = hidden > 0 && (
    <span className="badge badge-ghost badge-sm">{t("+%{count} more", { count: hidden })}</span>
  );
  return (
    <div
      id="active-download-alert"
      role="status"
      className="alert alert-info alert-soft alert-vertical sm:alert-horizontal mb-6"
    >
      <div
        id="active-download-progress"
        className={`radial-progress shrink-0 ${TRACK} ${ringColor(summary.state)}`}
        style={ringStyle(percent, "3.25rem", "0.3rem")}
        role="progressbar"
        aria-valuenow={percent}
        aria-valuemin={0}
        aria-valuemax={100}
        aria-label={t("Overall download progress")}
      >
        <span className="text-xs font-semibold tabular-nums">{percent}%</span>
      </div>
      <div className="w-full min-w-0 flex-1 space-y-2">
        <div className="flex flex-wrap items-center justify-center gap-2 sm:justify-start">
          <h3 id="active-download-heading" className="font-bold">
            {heading(t, item, summary)}
          </h3>
          {summary.state && (
            <span
              id="active-download-state"
              className={`badge badge-sm badge-soft ${
                summary.state === "paused" ? "badge-warning" : "badge-info"
              }`}
            >
              {statusLabel(t, summary.state)}
            </span>
          )}
          {summary.eta !== null && (
            <span
              id="active-download-eta"
              className="badge badge-ghost badge-sm gap-1 tabular-nums"
            >
              <HeroIcon name="clock" className="size-3" />
              {t("%{eta} left", { eta: formatEta(t, summary.eta) })}
            </span>
          )}
        </div>
        {item.type === "movie" ? (
          <>
            {visible.map(({ download }) => (
              <p key={download.id} className="truncate font-mono text-sm opacity-80">
                {download.title}
              </p>
            ))}
            {more}
          </>
        ) : (
          <ul
            id="active-download-items"
            className="flex flex-wrap justify-center gap-1.5 sm:justify-start"
          >
            {visible.map((entry) => (
              <li
                key={entry.download.id}
                className="tooltip tooltip-bottom"
                data-tip={`${statusLabel(t, entry.download.status)} · ${Math.round(entry.download.progress)}% · ${entry.download.title}`}
              >
                <span
                  className={`badge badge-info badge-outline badge-sm gap-1 ${
                    entry.kind === "other" ? "max-w-56 truncate" : "font-mono tabular-nums"
                  }`}
                >
                  {entry.kind === "season_pack" && (
                    <HeroIcon name="archive-box" className="size-3" />
                  )}
                  {itemLabel(t, entry)}
                </span>
              </li>
            ))}
            {more && <li>{more}</li>}
          </ul>
        )}
      </div>
      <Link
        id="active-download-link"
        to="/downloads"
        className="btn btn-ghost btn-sm shrink-0 gap-1"
      >
        {t("View downloads")} <HeroIcon name="arrow-right" className="size-4" />
      </Link>
    </div>
  );
}

function FailedGrab({ download, canDismiss }: { download: ItemDownload; canDismiss: boolean }) {
  const t = useT();
  const refresh = useRefreshLibrary();
  const dismiss = useMutation({
    mutationFn: async () => {
      const { response } = await api.DELETE("/api/v1/downloads/{id}", {
        params: { path: { id: download.id } },
      });
      if (response.status === 404) {
        flash("error", t("That download no longer exists."));
      } else if (!response.ok) {
        throw new Error("could not dismiss the download");
      }
    },
    onError: () => flash("error", t("An error occurred")),
    onSettled: refresh,
  });
  return (
    <div role="alert" className="alert alert-error mb-6" id="failed-grab-alert">
      <HeroIcon name="exclamation-triangle" className="h-6 w-6" />
      <div className="flex-1">
        <h3 className="font-bold">{t("Download failed")}</h3>
        <div className="text-sm">
          {download.error_message
            ? `${download.title} — ${download.error_message}`
            : download.title}
        </div>
      </div>
      {canDismiss && (
        <button
          type="button"
          className="btn btn-ghost btn-sm"
          id="dismiss-failed-grab"
          disabled={dismiss.isPending}
          onClick={() => dismiss.mutate()}
        >
          {t("Dismiss")}
        </button>
      )}
    </div>
  );
}

/** What is downloading wins; a grab in flight or a failed one shows only when nothing is. */
export function DownloadBanner({
  item,
  downloads,
  summary,
  canEdit,
}: {
  item: Detail;
  downloads: ItemDownload[];
  summary: DownloadSummary | null;
  canEdit: boolean;
}) {
  const t = useT();
  if (summary) {
    return <ActiveDownloads item={item} summary={summary} />;
  }
  const grab = grabStatus(downloads);
  if (!grab) {
    return null;
  }
  if (grab.status === "failed") {
    return <FailedGrab download={grab} canDismiss={canEdit} />;
  }
  return (
    <div role="status" className="alert alert-info mb-6" id="grabbing-alert">
      <span className="loading loading-spinner loading-sm" />
      <div className="flex-1">
        <h3 className="font-bold">{t("Sending to download client")}</h3>
        <div className="text-sm">{grab.title}</div>
      </div>
    </div>
  );
}

/** `DownloadComponents.episode_download_ring/1`: stands in for an episode's status chip. */
export function EpisodeDownloadRing({
  episodeId,
  download,
}: {
  episodeId: string;
  download: ItemDownload;
}) {
  const t = useT();
  const percent = Math.round(download.progress);
  const label = `${statusLabel(t, download.status)} ${percent}% · ${download.title}`;
  return (
    <div className="tooltip tooltip-left @md/eprow:justify-self-end" data-tip={label}>
      <div
        id={`episode-${episodeId}-download`}
        className={`radial-progress ${TRACK} ${ringColor(download.status)}`}
        style={ringStyle(percent, "1.25rem", "0.2rem")}
        role="progressbar"
        aria-label={label}
        aria-valuenow={percent}
        aria-valuemin={0}
        aria-valuemax={100}
      />
    </div>
  );
}

/** The one line worth reading about a download that left no file (`download_note/1`). */
function downloadNote(t: T, d: ItemDownload): string {
  if (d.import_failure_reason) {
    return t("Import failed: %{reason}", { reason: d.import_failure_reason });
  }
  if (d.import_last_error) {
    return t("Import error: %{error}", { error: serverText(d.import_last_error) });
  }
  if (d.error_message) {
    return t("Error: %{message}", { message: d.error_message });
  }
  if (d.imported_at) {
    return t("Imported %{when}", { when: relativeShort(t, d.imported_at) });
  }
  return d.completed_at ? t("Completed, waiting to import") : t("In progress");
}

/** The downloads recorded for an episode without a file. */
export function EpisodeDownloads({ downloads }: { downloads: ItemDownload[] }) {
  const t = useT();
  if (downloads.length === 0) {
    return (
      <p className="text-xs text-base-content/60">
        {t(
          "No download has been recorded for this episode. Search for a release, or find a file already on disk.",
        )}
      </p>
    );
  }
  return (
    <div className="space-y-1">
      <div className="text-xs font-medium text-base-content/60">
        {t("Downloads for this episode")}
      </div>
      {downloads.map((d) => (
        <div key={d.id} className="flex flex-col gap-1 rounded bg-base-100 p-2 text-xs">
          <span className="truncate font-mono">{d.title}</span>
          <span className="text-base-content/60">{downloadNote(t, d)}</span>
        </div>
      ))}
    </div>
  );
}
