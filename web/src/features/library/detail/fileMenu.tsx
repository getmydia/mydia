import { useMutation, useQuery } from "@tanstack/react-query";
import { createContext, type ReactNode, useContext, useMemo, useState } from "react";
import { api } from "../../../api/client";
import { useMe } from "../../../app/auth";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import { formatDateTime } from "../../accounts/adminUi";
import { CopyStreamLink } from "../../streaming/CopyStreamLink";
import { HeroIcon } from "../HeroIcon";
import { libraryKey } from "../ListingPage";
import { formatFileSize } from "../PosterCard";
import type { MediaFile } from "./model";
import { answer, errorCode, useRefreshLibrary } from "./request";

type FileMenu = {
  showDetails: (file: MediaFile) => void;
  prefer: (file: MediaFile) => void;
  setExtra: (file: MediaFile, extra: boolean) => void;
  /** "Not this item": back to the review inbox, the file left as it is. */
  review: (file: MediaFile) => void;
};

const Context = createContext<FileMenu | null>(null);

/** What a file row's menu does; `null` outside a detail page. */
export const useFileMenu = () => useContext(Context);

/** Gives the page's file rows their actions, and shows a file's details. */
export function FileMenuProvider({ children }: { children: ReactNode }) {
  const t = useT();
  const refresh = useRefreshLibrary();
  const [shown, setShown] = useState<MediaFile | null>(null);
  const { mutate: prefer } = useMutation({
    mutationFn: (file: MediaFile) =>
      answer(
        api.POST("/api/v1/library/files/{id}/preferred", { params: { path: { id: file.id } } }),
      ),
    onSuccess: () => flash("info", t("Marked as preferred version")),
    onError: () => flash("error", t("Failed to mark file as preferred")),
    onSettled: refresh,
  });
  const { mutate: classify } = useMutation({
    mutationFn: ({ file, extra }: { file: MediaFile; extra: boolean }) =>
      answer(
        api.PUT("/api/v1/library/files/{id}/extra", {
          params: { path: { id: file.id } },
          body: { extra },
        }),
      ),
    onSuccess: () => flash("info", t("File reclassified")),
    onError: () => flash("error", t("Could not reclassify that file")),
    onSettled: refresh,
  });
  const { mutate: review } = useMutation({
    mutationFn: (file: MediaFile) =>
      answer(api.POST("/api/v1/library/files/{id}/review", { params: { path: { id: file.id } } })),
    onSuccess: () =>
      flash(
        "info",
        t("File removed from this item and sent to Review. The file is untouched on disk."),
      ),
    onError: (e) =>
      flash(
        "error",
        errorCode(e) === "no_library_path"
          ? t(
              'This file predates library paths, so it cannot be sent to Review. Use Delete with "keep file on disk" instead.',
            )
          : t("Could not send this file to Review"),
      ),
    onSettled: refresh,
  });
  const menu = useMemo<FileMenu>(
    () => ({
      showDetails: setShown,
      prefer,
      setExtra: (file, extra) => classify({ file, extra }),
      review,
    }),
    [prefer, classify, review],
  );
  return (
    <Context.Provider value={menu}>
      {children}
      {shown && <FileDetailsModal file={shown} onClose={() => setShown(null)} />}
    </Context.Provider>
  );
}

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div>
      <h4 className="mb-2 text-sm font-semibold text-base-content/70">{title}</h4>
      {children}
    </div>
  );
}

/** `Modals.file_details_modal/1`. */
function FileDetailsModal({ file, onClose }: { file: MediaFile; onClose: () => void }) {
  const t = useT();
  const query = useQuery({
    queryKey: [...libraryKey, "file-details", file.id],
    queryFn: () =>
      answer(api.GET("/api/v1/library/files/{id}/details", { params: { path: { id: file.id } } })),
  });
  const d = query.data;
  const prefs = (useMe().data?.preferences ?? {}) as Record<string, unknown>;
  const unknown = <span className="text-base-content/50">{t("Unknown")}</span>;
  return (
    <div
      id="file-details-modal"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-label={t("Media File Details")}
    >
      <div className="modal-box max-w-2xl">
        <h3 className="mb-4 text-lg font-bold">{t("Media File Details")}</h3>
        {query.isPending && (
          <div className="flex justify-center py-12">
            <span className="loading loading-spinner loading-lg" role="status" />
          </div>
        )}
        {query.isError && (
          <div role="alert" className="alert alert-error">
            {t("An error occurred")}
          </div>
        )}
        {d && (
          <div className="space-y-4">
            <Section title={t("File Path")}>
              <p className="rounded-box bg-base-200 p-3 font-mono text-sm break-all">
                {d.path ?? t("Unknown")}
              </p>
            </Section>
            <Section title={t("Stream Link")}>
              <div className="rounded-box bg-base-200 p-3">
                <CopyStreamLink fileId={file.id} />
              </div>
              <p className="mt-1 text-xs text-base-content/60">
                {t(
                  "Opens in your default video app, or paste it into VLC, mpv or Infuse. Anyone with this link can stream the file, so share it like a password.",
                )}
              </p>
            </Section>
            <div className="grid grid-cols-2 gap-4 text-sm">
              <Section title={t("Resolution")}>
                {d.resolution ? (
                  <span className="badge badge-primary">{d.resolution}</span>
                ) : (
                  unknown
                )}
              </Section>
              <Section title={t("Size")}>{formatFileSize(d.size)}</Section>
              <Section title={t("Video Codec")}>{d.codec ?? t("Unknown")}</Section>
              <Section title={t("Audio Codec")}>{d.audio_codec ?? t("Unknown")}</Section>
              <Section title={t("HDR Format")}>
                {d.hdr ? (
                  <span className="badge badge-accent">{d.hdr}</span>
                ) : (
                  <span className="text-base-content/50">{t("None")}</span>
                )}
                {d.dolby_vision_profile != null && (
                  <span className="badge badge-ghost badge-sm">
                    {t("Profile %{profile}", { profile: d.dolby_vision_profile })}
                  </span>
                )}
              </Section>
              <Section title={t("Bitrate")}>
                {d.bitrate
                  ? t("%{mbps} Mbps", { mbps: Math.round(d.bitrate / 10_000) / 100 })
                  : unknown}
              </Section>
            </div>
            <Section title={t("Verification Status")}>
              {d.verified_at ? (
                <span className="text-sm text-success">
                  <HeroIcon name="check-circle" className="inline h-4 w-4" />{" "}
                  {t("Verified on %{date}", { date: formatDateTime(d.verified_at, prefs) ?? "" })}
                </span>
              ) : (
                <span className="text-sm text-warning">
                  <HeroIcon name="exclamation-triangle" className="inline h-4 w-4" />{" "}
                  {t("Not verified")}
                </span>
              )}
            </Section>
            {d.origin && (
              <Section title={t("Origin")}>
                <p className="text-sm">
                  {t("Imported from the download %{title}", { title: d.origin.title })}
                </p>
                {d.origin.added_outside && (
                  <p className="mt-1 text-sm">
                    <span className="badge badge-warning badge-sm">{t("Added outside Mydia")}</span>
                  </p>
                )}
                {d.origin.match_reason && (
                  <p className="mt-1 text-xs text-base-content/70">{d.origin.match_reason}</p>
                )}
              </Section>
            )}
            {d.metadata && (
              <Section title={t("Additional Metadata")}>
                <pre className="overflow-x-auto rounded-box bg-base-200 p-3 text-xs">
                  {JSON.stringify(d.metadata, null, 2)}
                </pre>
              </Section>
            )}
          </div>
        )}
        <div className="modal-action">
          <button type="button" className="btn" onClick={onClose}>
            {t("Close")}
          </button>
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}
