import { useMutation } from "@tanstack/react-query";
import { useState } from "react";
import { useT } from "../../i18n";
import { ApiFailure, Modal } from "../accounts/adminUi";
import { episodeCode } from "../library/dateNames";
import {
  type DownloadView,
  importMatchFiles,
  type MatchFile,
  type MatchFiles,
  StatusFailure,
} from "./api";
import { busyText, formatFileSize, type Translate } from "./format";
import { HeroIcon } from "./heroIcons";

const MOVIE = "movie";

function probeLabel(t: Translate, probe: NonNullable<MatchFile["probe"]>): string {
  const detail = probe.detail;
  switch (probe.status) {
    case "media":
      return t("Media (%{detail})", { detail });
    case "not_media":
      return t("Not media (%{detail})", { detail });
    default:
      return t("Unknown (%{detail})", { detail });
  }
}

function skipLabel(t: Translate, reason: string): string {
  return reason === "not_video_extension"
    ? t("skipped: unsupported file type for this library")
    : t("skipped: %{reason}", { reason });
}

/** `Blacklists.extract_key/1`'s outcome, as the reject button's tooltip. */
function rejectHint(t: Translate, download: DownloadView): string {
  const metadata = download.metadata as Record<string, unknown> | null;
  if (!download.indexer && !metadata?.indexer) {
    return t("Remove this download and search again (no indexer to blacklist)");
  }
  return metadata?.guid
    ? t("Blacklist this release and search again")
    : t("Remove this download and search again (no release id to blacklist)");
}

/** `Components.match_files_modal/1`: every file a failed import saw, each matched by hand or ignored. */
export function MatchFilesModal({
  download,
  listing,
  onClose,
  onQueued,
  onGone,
  onReject,
}: {
  download: DownloadView;
  listing: MatchFiles;
  onClose: () => void;
  onQueued: (count: number) => void;
  onGone: () => void;
  onReject: () => void;
}) {
  const t = useT();
  const blocked = listing.target === "unmatched" || listing.target === "tv_show_no_episodes";
  const [targets, setTargets] = useState<Record<string, string>>(() => {
    const guessed: Record<string, string> = {};
    for (const file of listing.files) {
      const episode = listing.episodes.find(
        (e) => e.season_number === file.parsed_season && e.episode_number === file.parsed_episode,
      );
      if (episode && !file.missing) {
        guessed[file.path] = episode.id;
      }
    }
    return guessed;
  });
  const [error, setError] = useState<string | null>(null);

  const submit = useMutation({
    mutationFn: () =>
      importMatchFiles(
        download.id,
        Object.entries(targets)
          .filter(([, target]) => target !== "")
          .map(([path, target]) => ({ path, episode_id: target === MOVIE ? null : target })),
      ),
    onSuccess: onQueued,
    onError: (e) => {
      if (e instanceof StatusFailure && e.status === 404) {
        onGone();
        return;
      }
      const code = e instanceof ApiFailure ? e.message : "";
      setError(
        code === "invalid_target"
          ? t(
              "One or more selected targets are no longer valid for this download. Close and reopen Match files, then try again.",
            )
          : code === "no_files"
            ? t("Select at least one file to import.")
            : (busyText(t, code) ?? t("Failed to queue the import.")),
      );
    },
  });

  return (
    <Modal id="match-files-modal" title={t("Match files")} onClose={onClose}>
      <p className="text-sm text-base-content/60 truncate">{download.title}</p>

      {listing.source === "snapshot" && (
        <p className="alert alert-warning mt-3 text-sm">
          <HeroIcon name="exclamation-triangle" className="size-4" />
          {t(
            "Mydia cannot read this download's folder right now, so this is the listing recorded when the import failed.",
          )}
        </p>
      )}

      {blocked && (
        <p id="match-files-blocked" className="alert alert-warning mt-3 text-sm">
          <HeroIcon name="exclamation-triangle" className="size-4" />
          {listing.target === "unmatched"
            ? t(
                "This download has no matched title, so its files cannot be matched to a destination yet.",
              )
            : t(
                "This show's episodes have not been loaded yet, so these files cannot be matched to one. Refresh the show's episode list, then try again.",
              )}
        </p>
      )}

      {error && (
        <p id="match-files-error" role="alert" className="alert alert-error mt-3 text-sm">
          {error}
        </p>
      )}

      <form
        id="match-files-form"
        className="mt-4 space-y-2"
        onSubmit={(event) => {
          event.preventDefault();
          setError(null);
          submit.mutate();
        }}
      >
        {listing.files.map((file) => (
          <div
            key={file.path}
            className="flex items-start gap-3 bg-base-200 rounded-lg px-3 py-2 max-sm:flex-col"
          >
            <div className="flex-1 min-w-0 max-sm:w-full">
              <div
                className={`text-sm font-mono truncate ${file.missing ? "line-through opacity-50" : ""}`}
                title={file.path}
              >
                {file.name}
              </div>
              <div className="text-xs text-base-content/50">
                {formatFileSize(file.size)}
                {file.probe && <span> • {probeLabel(t, file.probe)}</span>}
                {file.skip_reason && <span> • {skipLabel(t, file.skip_reason)}</span>}
              </div>
            </div>
            {blocked ? (
              <span className="select select-sm select-bordered w-56 flex items-center text-base-content/40 italic">
                {t("Can't match yet")}
              </span>
            ) : (
              <select
                className="select select-bordered select-sm w-56"
                aria-label={file.name}
                disabled={file.missing}
                value={targets[file.path] ?? ""}
                onChange={(event) => setTargets({ ...targets, [file.path]: event.target.value })}
              >
                <option value="">{t("Ignore")}</option>
                {listing.target === "movie" ? (
                  <option value={MOVIE}>{t("Import as this movie")}</option>
                ) : (
                  listing.episodes.map((episode) => (
                    <option key={episode.id} value={episode.id}>
                      {episodeCode(episode)}
                      {episode.title ? ` - ${episode.title}` : ""}
                    </option>
                  ))
                )}
              </select>
            )}
          </div>
        ))}
      </form>

      <div className="modal-action">
        <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>
          {t("Cancel")}
        </button>
        <button
          type="button"
          id="match-files-reject"
          className="btn btn-warning btn-sm"
          title={rejectHint(t, download)}
          onClick={onReject}
        >
          {t("Reject release")}
        </button>
        <button
          type="submit"
          form="match-files-form"
          id="match-files-import"
          className="btn btn-primary btn-sm"
          disabled={blocked || submit.isPending}
        >
          <HeroIcon name="arrow-down-tray" className="size-4" /> {t("Import selected")}
        </button>
      </div>
    </Modal>
  );
}
