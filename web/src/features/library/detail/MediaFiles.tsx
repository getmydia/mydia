import type { CSSProperties } from "react";
import { useT } from "../../../i18n";
import { CopyStreamLink } from "../../streaming/CopyStreamLink";
import { SubtitleButton, SubtitleTrackBadges } from "../../subtitles/SubtitleManager";
import { HeroIcon } from "../HeroIcon";
import { formatFileSize } from "../PosterCard";
import { useFileMenu } from "./fileMenu";
import { useItemData } from "./itemData";
import { type Detail, fileName, type MediaFile, shortenCodec } from "./model";
import { availableResolutions, TranscodeBadges } from "./Transcodes";

/** `AudioTrackComponents.audio_tracks/1`; the language only when tracks differ in it. */
export function AudioTracks({
  file,
  fallback,
  className = "",
}: {
  file: MediaFile;
  fallback?: string;
  className?: string;
}) {
  const t = useT();
  const tracks = file.audio_tracks;
  const column = shortenCodec(file.audio_codec) ?? fallback;
  if (tracks.length === 0 && !column) {
    return null;
  }
  const languages = new Set(tracks.map((track) => track.language).filter(Boolean));
  return (
    <span
      id={`audio-tracks-${file.id}`}
      className={`inline-flex flex-wrap items-center gap-x-1.5 gap-y-0.5 ${className}`}
    >
      {tracks.length === 0 ? (
        <span title={file.audio_codec ?? undefined}>{column}</span>
      ) : (
        tracks.map((track, i) => (
          <span
            // biome-ignore lint/suspicious/noArrayIndexKey: tracks of one file have no other identity
            key={i}
            className={`inline-flex items-baseline gap-1 ${track.commentary ? "opacity-60" : ""}`}
            title={track.title}
          >
            {i > 0 && (
              <span className="mr-0.5 opacity-40" aria-hidden="true">
                ·
              </span>
            )}
            <span>{track.label ?? t("Unknown")}</span>
            {languages.size > 1 && track.language && (
              <span className="uppercase opacity-70">{track.language}</span>
            )}
            {track.commentary && <span className="italic">{t("commentary")}</span>}
          </span>
        ))
      )}
    </span>
  );
}

// Spelled out in full: Tailwind does not see interpolated class names.
const STRIP = {
  mfrow: {
    square: "btn btn-ghost btn-square @md/mfrow:btn-sm",
    primary: "btn btn-primary gap-1.5 @md/mfrow:btn-sm",
    label: "",
    icon: "h-5 w-5",
  },
  eprow: {
    square: "btn btn-ghost btn-square @md/eprow:btn-xs",
    primary: "btn btn-primary gap-1.5 @md/eprow:btn-xs",
    label: "@md/eprow:sr-only @xl/eprow:not-sr-only",
    icon: "h-4 w-4",
  },
};

/** `Components.file_actions/1`: play, stream link, subtitles, and a menu for the rest. */
export function FileActions({
  file,
  container,
  subtitleButtonId,
  playUrl,
  canEdit,
  itemKind,
  demotable = false,
  onDeleteFile,
}: {
  file: MediaFile;
  container: keyof typeof STRIP;
  subtitleButtonId: string;
  playUrl?: string;
  canEdit: boolean;
  /** What the file belongs to, for "Not this ...". */
  itemKind: "episode" | "movie" | "show";
  demotable?: boolean;
  onDeleteFile?: (file: MediaFile) => void;
}) {
  const t = useT();
  const actions = useFileMenu();
  const { transcodes, startTranscode } = useItemData();
  const resolutions = startTranscode
    ? availableResolutions(
        file,
        transcodes.filter((job) => job.media_file_id === file.id),
      )
    : [];
  const notThis = {
    episode: { label: t("Not this episode"), aria: t("This file is not this episode") },
    movie: { label: t("Not this movie"), aria: t("This file is not this movie") },
    show: { label: t("Not this show"), aria: t("This file is not this show") },
  }[itemKind];
  const cls = STRIP[container];
  const menu = `file-actions-menu-${file.id}`;
  const anchor = `--file-actions-${file.id}`;
  return (
    <div className="flex flex-shrink-0 flex-wrap items-center justify-end gap-1">
      {playUrl && (
        <a
          id={`play-${file.id}`}
          href={playUrl}
          className={cls.square}
          title={t("Play this file")}
          aria-label={t("Play this file")}
        >
          <HeroIcon name="play-solid" className={cls.icon} />
        </a>
      )}
      <CopyStreamLink fileId={file.id} className={cls.primary} labelClassName={cls.label} />
      <SubtitleButton
        file={file}
        canEdit={canEdit}
        buttonId={subtitleButtonId}
        className={cls.square}
        iconClassName={cls.icon}
      />
      {actions && (
        <button
          id={`file-details-open-${file.id}`}
          type="button"
          className={cls.square}
          aria-label={t("View file details")}
          title={t("View file details")}
          onClick={() => actions.showDetails(file)}
        >
          <HeroIcon name="information-circle" className={cls.icon} />
        </button>
      )}
      {canEdit && onDeleteFile && (
        <>
          <button
            id={`file-actions-more-${file.id}`}
            type="button"
            className={cls.square}
            popoverTarget={menu}
            style={{ anchorName: anchor } as CSSProperties}
            aria-label={t("More file actions")}
            title={t("More")}
          >
            <HeroIcon name="ellipsis-horizontal" className={cls.icon} />
          </button>
          <ul
            id={menu}
            popover="auto"
            className="dropdown dropdown-end menu ms-0 w-56 rounded-box border border-base-300 bg-base-100 p-2 whitespace-normal shadow-lg before:hidden"
            style={{ positionAnchor: anchor, positionTryFallbacks: "flip-block" } as CSSProperties}
          >
            {actions && (
              <>
                <li>
                  <button
                    id={`mark-preferred-${file.id}`}
                    type="button"
                    popoverTarget={menu}
                    popoverTargetAction="hide"
                    className="gap-2"
                    onClick={() => actions.prefer(file)}
                  >
                    <HeroIcon name="star" className="h-4 w-4" /> {t("Mark as preferred")}
                  </button>
                </li>
                {resolutions.length > 0 && <li className="menu-title">{t("Pre-transcode")}</li>}
                {resolutions.map((resolution) => (
                  <li key={resolution}>
                    <button
                      id={`pre-transcode-${file.id}-${resolution}`}
                      type="button"
                      popoverTarget={menu}
                      popoverTargetAction="hide"
                      className="gap-2"
                      onClick={() => startTranscode?.({ file, resolution })}
                    >
                      <HeroIcon name="wrench" className="h-4 w-4" /> {resolution}
                    </button>
                  </li>
                ))}
                <li />
                {demotable && (
                  <li>
                    <button
                      id={`demote-${file.id}`}
                      type="button"
                      popoverTarget={menu}
                      popoverTargetAction="hide"
                      className="gap-2"
                      onClick={() => actions.setExtra(file, true)}
                    >
                      <HeroIcon name="chevron-double-down" className="h-4 w-4" />{" "}
                      {t("Move to extras")}
                    </button>
                  </li>
                )}
                <li>
                  <button
                    id={`not-this-item-${file.id}`}
                    type="button"
                    popoverTarget={menu}
                    popoverTargetAction="hide"
                    className="gap-2"
                    aria-label={notThis.aria}
                    onClick={() => actions.review(file)}
                  >
                    <HeroIcon name="arrow-uturn-left" className="h-4 w-4" /> {notThis.label}
                  </button>
                </li>
                <li />
              </>
            )}
            <li>
              <button
                id={`file-delete-${file.id}`}
                type="button"
                popoverTarget={menu}
                popoverTargetAction="hide"
                className="gap-2 text-error"
                onClick={() => onDeleteFile(file)}
              >
                <HeroIcon name="trash" className="h-4 w-4" /> {t("Delete file")}
              </button>
            </li>
          </ul>
        </>
      )}
    </div>
  );
}

/** `Components.media_files_section/1`: the files on the item itself, extras folded away. */
export function MediaFilesSection({
  item,
  canEdit,
  onDeleteFile,
}: {
  item: Detail;
  canEdit: boolean;
  onDeleteFile?: (file: MediaFile) => void;
}) {
  const t = useT();
  const actions = useFileMenu();
  if (item.files.length === 0) {
    return null;
  }
  const versions = item.files.filter((f) => !f.extra_kind);
  const extras = item.files.filter((f) => f.extra_kind);
  return (
    <div id="media-files-section" className="card mb-4 bg-base-200 shadow-lg md:mb-6">
      <div className="@container/mfrow card-body p-4 md:p-6">
        <h2 className="card-title mb-3 text-lg md:mb-4 md:text-xl">{t("Media Files")}</h2>
        <ul className="menu w-full flex-nowrap rounded-box bg-base-100 p-0">
          {versions.map((file) => (
            <li key={file.id} id={`version-${file.id}`} className="min-w-0 flex-nowrap">
              <div className="flex min-w-0 flex-col items-stretch gap-3 rounded-none p-4 transition-colors hover:bg-base-200">
                <div className="flex min-w-0 flex-col gap-3 @md/mfrow:flex-row @md/mfrow:items-start @md/mfrow:justify-between @md/mfrow:gap-4">
                  <div className="flex min-w-0 flex-col gap-2 @md/mfrow:flex-1">
                    <p
                      id={`file-name-${file.id}`}
                      className="line-clamp-2 font-mono text-sm leading-relaxed wrap-anywhere text-base-content"
                      title={file.path ?? undefined}
                    >
                      {fileName(t, file)}
                    </p>
                    <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5 text-xs text-base-content/70">
                      <span className="badge badge-primary badge-sm">
                        {file.resolution ?? t("Unknown")}
                      </span>
                      <div className="flex items-center gap-1.5">
                        <HeroIcon name="film" className="h-3.5 w-3.5" />
                        <span title={file.codec ?? undefined}>
                          {shortenCodec(file.codec) ?? t("Unknown")}
                        </span>
                      </div>
                      <div className="flex items-center gap-1.5">
                        <HeroIcon name="speaker-wave" className="h-3.5 w-3.5" />
                        <AudioTracks file={file} fallback={t("Unknown")} />
                      </div>
                      <div className="flex items-center gap-1.5">
                        <HeroIcon name="circle-stack" className="h-3.5 w-3.5" />
                        <span className="font-mono">{formatFileSize(file.size)}</span>
                      </div>
                    </div>
                    <SubtitleTrackBadges fileId={file.id} />
                  </div>
                  <FileActions
                    file={file}
                    container="mfrow"
                    subtitleButtonId={`subtitle-open-file-${file.id}`}
                    canEdit={canEdit}
                    itemKind={item.type === "movie" ? "movie" : "show"}
                    demotable
                    onDeleteFile={onDeleteFile}
                  />
                </div>
                <TranscodeBadges file={file} />
              </div>
            </li>
          ))}
        </ul>
        {extras.length > 0 && (
          <details id="extras-disclosure" className="mt-4">
            <summary className="cursor-pointer text-sm font-medium text-base-content/70 hover:text-base-content">
              {t("Extras (%{count})", { count: extras.length })}
            </summary>
            <ul className="menu mt-2 w-full flex-nowrap rounded-box bg-base-100 p-0">
              {extras.map((file) => (
                <li key={file.id} id={`extra-${file.id}`} className="min-w-0 flex-nowrap">
                  <div className="flex min-w-0 flex-col items-stretch gap-3 rounded-none p-4 @md/mfrow:flex-row @md/mfrow:items-center @md/mfrow:justify-between">
                    <div className="flex min-w-0 flex-col gap-1">
                      <p
                        className="line-clamp-2 font-mono text-sm wrap-anywhere"
                        title={file.path ?? undefined}
                      >
                        {fileName(t, file)}
                      </p>
                      <div className="flex flex-wrap gap-2 text-xs text-base-content/60">
                        <span className="badge badge-ghost badge-sm">{file.extra_kind}</span>
                        {file.extra_source && (
                          <span className="badge badge-ghost badge-sm">
                            {t("detected by %{source}", { source: file.extra_source })}
                          </span>
                        )}
                        <span className="font-mono">{formatFileSize(file.size)}</span>
                      </div>
                    </div>
                    {canEdit && actions && (
                      <button
                        id={`promote-${file.id}`}
                        type="button"
                        className="btn btn-ghost self-end @md/mfrow:self-auto @md/mfrow:btn-sm"
                        title={t("This is a version, not an extra")}
                        onClick={() => actions.setExtra(file, false)}
                      >
                        <HeroIcon name="chevron-double-up" className="h-4 w-4" /> {t("Version")}
                      </button>
                    )}
                  </div>
                </li>
              ))}
            </ul>
          </details>
        )}
      </div>
    </div>
  );
}
