import { Link } from "@tanstack/react-router";
import { type CSSProperties, type ReactNode, useEffect } from "react";
import { formatDisplay, useTimeDisplay } from "../../app/timeDisplay";
import { cx } from "../../components/AppLink";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import type { DownloadView } from "./api";
import { FilesPanel } from "./FilesPanel";
import {
  displayStatus,
  displayTitle,
  formatDuration,
  formatFileSize,
  formatNextRetry,
  formatProtocol,
  formatQuality,
  formatRelativeTime,
  importIssue,
  progressValue,
  softStalled,
  stallElapsedSeconds,
} from "./format";
import { HeroIcon } from "./heroIcons";

/**
 * `DownloadsLive.DetailDrawer`: the side panel for one download, opened from a
 * row through `?download=<id>`. The download URL is never shown: it carries
 * indexer keys and tracker passkeys.
 */
export function DetailDrawer({
  download,
  clientUrl,
  actions,
  onApplyMapping,
  applyingMapping,
  onClose,
}: {
  download: DownloadView;
  clientUrl: string | undefined;
  actions: ReactNode;
  onApplyMapping?: () => void;
  applyingMapping: boolean;
  onClose: () => void;
}) {
  const t = useT();
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => event.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const badge = displayStatus(t, download);
  const title = displayTitle(download);
  const metadata = (download.metadata ?? {}) as Record<string, unknown>;
  const queue = download.imported_at == null;
  const indeterminate = ["queued", "checking"].includes(download.status);
  const progress = Math.trunc(progressValue(download.progress));
  const placement = copiedPlacement(metadata);
  const retries = download.import_retry_count ?? 0;

  return (
    <dialog id="download-detail" className="modal modal-end" open aria-labelledby="download-title">
      <div className="modal-box h-full max-h-none w-full max-w-lg rounded-none">
        <div className="py-4">
          <div className="flex min-h-full flex-col gap-5">
            <div className="flex items-start gap-4 pr-8">
              <div className="min-w-0 flex-1">
                <h3 id="download-title" className="text-lg font-semibold">
                  {download.library_item_id ? (
                    <Link to={`/media/${download.library_item_id}`} className="link link-hover">
                      {title}
                    </Link>
                  ) : (
                    title
                  )}
                </h3>
                <div className="mt-1 flex flex-wrap items-center gap-2">
                  <span className={`badge badge-sm ${badge.badgeClass}`}>{badge.label}</span>
                  {download.indexer && (
                    <span className="badge badge-ghost badge-sm">{download.indexer}</span>
                  )}
                </div>
              </div>
              {queue && !indeterminate && (
                <div
                  className="radial-progress shrink-0 text-xs text-primary"
                  style={{ "--value": progress, "--size": "3.5rem" } as CSSProperties}
                  role="progressbar"
                  aria-valuenow={progress}
                >
                  {progress}%
                </div>
              )}
            </div>

            {softStalled(download) && (
              <div role="alert" className="alert alert-warning alert-soft text-sm">
                <HeroIcon name="clock" className="size-4" />
                <span>
                  {t("No progress for %{duration}.", {
                    duration: formatDuration(t, stallElapsedSeconds(download)),
                  })}
                </span>
              </div>
            )}

            {download.import_last_error && (
              <div
                id="download-detail-import-error"
                role="alert"
                className="alert alert-error alert-soft items-start"
              >
                <HeroIcon name="exclamation-triangle" className="mt-0.5 size-4" />
                <div className="min-w-0">
                  <p className="text-sm font-medium">
                    {importIssue(download) === "retrying"
                      ? t("Import retrying")
                      : t("Import failed")}
                  </p>
                  <pre className="mt-1 whitespace-pre-wrap break-words text-xs">
                    {serverText(download.import_last_error)}
                  </pre>
                </div>
              </div>
            )}

            {download.import_failed_at &&
              download.import_failure_reason === "path_mapping_mismatch" && (
                <PathMappingBlock
                  download={download}
                  onApply={onApplyMapping}
                  applying={applyingMapping}
                />
              )}

            {placement && (
              <div
                id="import-placement-warning"
                role="alert"
                className="alert alert-warning alert-soft items-start"
              >
                <HeroIcon name="document-duplicate" className="mt-0.5 size-4" />
                <div className="min-w-0 text-sm">
                  <p className="font-medium">{t("Copied instead of hardlinked")}</p>
                  <p className="mt-1">
                    {placement.reason === "link_refused"
                      ? t(
                          "The download and library folders are on the same disk but reached through different mounts. Map one parent folder (for example /data) that holds both, and point the download client at the same path.",
                        )
                      : t(
                          "The download and library folders are on different filesystems, so hardlinks are not possible.",
                        )}
                  </p>
                </div>
              </div>
            )}

            {download.removal_error && (
              <div
                id="download-detail-removal-error"
                role="alert"
                className="alert alert-error alert-soft items-start"
              >
                <HeroIcon name="exclamation-triangle" className="mt-0.5 size-4" />
                <pre className="whitespace-pre-wrap break-words text-xs">
                  {t("Couldn't remove from %{client}: %{error}", {
                    client: download.download_client ?? "",
                    error: download.removal_error,
                  })}
                </pre>
              </div>
            )}

            <Section id="download-detail-release" legend={t.pt("release", "Release")}>
              <DetailRow label={t("Title")} value={download.title} />
              <DetailRow label={t("Quality")} value={formatQuality(metadata.quality)} />
              <DetailRow label={t("Protocol")} value={formatProtocol(metadata.download_protocol)} />
              <DetailRow
                label={t("Size")}
                value={download.size ? formatFileSize(download.size) : null}
              />
              <DetailRow label={t("Seeders")} value={numberText(metadata.seeders)} />
            </Section>

            {download.download_client && (
              <Section
                id="download-detail-client"
                legend={t("Client")}
                footer={
                  clientUrl && (
                    <a
                      id="download-detail-open-client"
                      href={clientUrl}
                      target="_blank"
                      rel="noopener noreferrer"
                      className="btn btn-outline btn-sm mt-2 w-fit"
                    >
                      <HeroIcon name="arrow-top-right-on-square" className="size-4" />
                      {t("Open in %{client}", { client: download.download_client })}
                    </a>
                  )
                }
              >
                <DetailRow label={t("Name")} value={download.download_client} />
                <DetailRow label={t("Client ID")} value={download.download_client_id} mono />
                <DetailRow label={t("Save path")} value={download.save_path} mono />
              </Section>
            )}

            {download.download_client && <FilesPanel key={download.id} download={download} />}

            <Timeline download={download} />

            {(download.import_reported_path || retries > 0 || download.import_next_retry_at) && (
              <Section id="download-detail-import" legend={t.pt("import", "Import")}>
                <DetailRow label={t("Reported path")} value={download.import_reported_path} mono />
                <DetailRow label={t("Failure")} value={download.import_failure_reason} />
                <DetailRow label={t("Attempts")} value={retries > 0 ? String(retries) : null} />
                <DetailRow
                  label={t("Next retry")}
                  value={
                    download.import_next_retry_at
                      ? formatNextRetry(t, download.import_next_retry_at)
                      : null
                  }
                />
              </Section>
            )}

            <div className="modal-action mt-auto">{actions}</div>
          </div>
        </div>
        <button
          id="download-detail-close"
          type="button"
          className="btn btn-sm btn-circle btn-ghost absolute right-2 top-2"
          aria-label={t("Close")}
          onClick={onClose}
        >
          <HeroIcon name="x-mark" className="w-5 h-5" />
        </button>
      </div>
      <div className="modal-backdrop">
        <button type="button" id="download-detail-backdrop" onClick={onClose}>
          {t("close")}
        </button>
      </div>
    </dialog>
  );
}

/** How the import placed the files, when it had to copy them. */
function copiedPlacement(metadata: Record<string, unknown>): { reason?: unknown } | null {
  const placement = metadata.import_placement;
  if (!placement || typeof placement !== "object") {
    return null;
  }
  const { method, reason } = placement as { method?: unknown; reason?: unknown };
  return method === "copy" ? { reason } : null;
}

function numberText(value: unknown): string | null {
  return typeof value === "number" || typeof value === "string" ? String(value) : null;
}

/** `DetailDrawer.path_mapping_block/1`: why the import can't see the files, and the way out. */
function PathMappingBlock({
  download,
  onApply,
  applying,
}: {
  download: DownloadView;
  onApply?: () => void;
  applying: boolean;
}) {
  const t = useT();
  const suggestion = download.path_mapping_suggestion;
  return (
    <div
      id="drawer-path-mapping"
      role="note"
      className="alert alert-warning alert-soft items-start text-sm"
    >
      <HeroIcon name="folder-open" className="mt-0.5 size-4" />
      <div className="min-w-0">
        <p>
          {t(
            "Mydia can't see the download client's path. This usually means its volume isn't mounted into the Mydia container at the same path.",
          )}
        </p>
        {suggestion ? (
          <>
            <p className="mt-2 break-all font-mono text-xs">
              {suggestion.remote_prefix} <span className="opacity-50">→</span>{" "}
              {suggestion.local_prefix}
            </p>
            <div className="mt-2 flex flex-wrap items-center gap-2">
              <button
                id={`drawer-apply-mapping-${download.id}`}
                type="button"
                className="btn btn-warning btn-xs"
                disabled={applying || !onApply}
                aria-label={t("Apply mapping %{remote} to %{local} and retry", {
                  remote: suggestion.remote_prefix,
                  local: suggestion.local_prefix,
                })}
                onClick={onApply}
              >
                {applying ? t("Applying…") : t("Apply mapping & retry")}
              </button>
              {download.path_mapping_affected_count ? (
                <span className="text-xs opacity-70">
                  {t.nt(
                    "Retries %{count} download",
                    "Retries %{count} downloads",
                    download.path_mapping_affected_count,
                  )}
                </span>
              ) : null}
            </div>
          </>
        ) : (
          <Link
            id={`drawer-path-mappings-link-${download.id}`}
            to="/admin/path-mappings"
            className="link link-warning mt-2 inline-block"
          >
            {t("Add a path mapping")}
          </Link>
        )}
      </div>
    </div>
  );
}

/** Only the events this download has reached, oldest first. */
function Timeline({ download }: { download: DownloadView }) {
  const t = useT();
  const display = useTimeDisplay();
  const muted = "text-base-content/60";
  const events = [
    {
      slug: "grabbed",
      label: t("Grabbed"),
      at: download.inserted_at,
      icon: "arrow-down-tray",
      color: muted,
    },
    {
      slug: "last-progress",
      label: t("Last progress"),
      at: download.last_progress_at,
      icon: "arrow-trending-up",
      color: muted,
    },
    {
      slug: "stalled",
      label: t("Stalled since"),
      at: download.stalled_since,
      icon: "clock",
      color: "text-warning",
    },
    {
      slug: "completed",
      label: t.pt("download", "Completed"),
      at: download.completed_at ?? download.db_completed_at,
      icon: "check",
      color: "text-success",
    },
    {
      slug: "imported",
      label: t.pt("download", "Imported"),
      at: download.imported_at,
      icon: "check-circle",
      color: "text-success",
    },
  ].flatMap(({ at, ...event }) => (at ? [{ ...event, at }] : []));
  return (
    <fieldset id="download-detail-timeline" className="fieldset">
      <legend className="fieldset-legend">{t("Timeline")}</legend>
      <ul className="timeline timeline-vertical timeline-compact">
        {events.map(({ slug, label, at, icon, color }, index) => (
          <li key={slug} id={`download-detail-event-${slug}`}>
            {index > 0 && <hr />}
            <div className="timeline-middle">
              <HeroIcon name={icon} className={`size-4 ${color}`} />
            </div>
            <div className="timeline-end timeline-box text-sm">
              <span className="font-medium">{label}</span>
              <span
                className="tooltip ml-1 text-base-content/60"
                data-tip={formatDisplay(at, "datetime", display)}
              >
                {formatRelativeTime(t, at, display)}
              </span>
            </div>
            {index < events.length - 1 && <hr />}
          </li>
        ))}
      </ul>
    </fieldset>
  );
}

function Section({
  id,
  legend,
  footer,
  children,
}: {
  id: string;
  legend: string;
  footer?: ReactNode;
  children: ReactNode;
}) {
  return (
    <fieldset id={id} className="fieldset">
      <legend className="fieldset-legend">{legend}</legend>
      <dl className="grid grid-cols-[max-content_1fr] gap-x-4 gap-y-1 text-sm">{children}</dl>
      {footer}
    </fieldset>
  );
}

function DetailRow({
  label,
  value,
  mono = false,
}: {
  label: string;
  value: string | null | undefined;
  mono?: boolean;
}) {
  if (!value) {
    return null;
  }
  return (
    <>
      <dt className="text-base-content/60">{label}</dt>
      <dd className={cx("break-all", mono && "font-mono text-xs")}>{value}</dd>
    </>
  );
}
