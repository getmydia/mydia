import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { type FormEvent, useId, useState } from "react";
import { useT } from "../../i18n";
import { HeroIcon } from "../library/HeroIcon";
import {
  deleteSubtitle,
  downloadSubtitle,
  failureMessage,
  rescanSubtitles,
  resyncSubtitle,
  type SubtitleSearchCandidate,
  type SubtitleSearchProvider,
  type SubtitleTrack,
  type SubtitleTrackFile,
  searchSubtitles,
  setSubtitleOffset,
  subtitleKeys,
  subtitleTracksQuery,
  uploadSubtitle,
} from "./api";
import { COMMON_SUBTITLE_LANGUAGES, SUBTITLE_LANGUAGES, subtitleLanguageName } from "./languages";

type T = ReturnType<typeof useT>;
type Flash = { kind: "info" | "error"; text: string };

/** `TrackSetting.@max_offset_ms`: ten minutes either way. */
const MAX_OFFSET_MS = 600_000;
/** Elixir's `allow_upload(:subtitle, max_file_size: 2_000_000)`. */
const MAX_UPLOAD_BYTES = 2_000_000;
const MAX_VISIBLE_CODES = 3;

/** The resync outcomes that mean the auto-sync did not produce a usable result. */
const DECLINED_RESYNC_STATES = new Set([
  "low_confidence",
  "implausible",
  "no_audio",
  "too_few_cues",
  "no_cues",
  "failed",
]);

function baseName(path: string): string {
  return path.split("/").filter(Boolean).pop() ?? "";
}

function displayName(t: T, file: SubtitleTrackFile): string {
  const name = baseName(file.relative_path ?? "") || baseName(file.path ?? "");
  return name || t("Unknown file");
}

function displayPath(file: SubtitleTrackFile): string {
  return file.path ?? file.relative_path ?? "";
}

export function resyncLabel(t: T, state: string | null | undefined): string | null {
  switch (state) {
    case "ok":
      return t("Synced automatically");
    case "already_synced":
      return t("Already in sync");
    case "low_confidence":
      return t("Could not match the audio confidently");
    case "implausible":
      return t("Result was out of range");
    case "no_audio":
      return t("No readable audio track");
    case "too_few_cues":
      return t("Too few subtitle lines to match reliably");
    case "no_cues":
      return t("No readable subtitle timings");
    case "failed":
      return t("Re-sync failed");
    default:
      return null;
  }
}

function declinedReason(t: T, track: SubtitleTrack): string | null {
  return typeof track.resync_state === "string" && DECLINED_RESYNC_STATES.has(track.resync_state)
    ? resyncLabel(t, track.resync_state)
    : null;
}

/** `SubtitleComponents.subtitle_badges/1`: one badge per language, capped at three. */
export function SubtitleBadges({ tracks, id }: { tracks: SubtitleTrack[]; id: string }) {
  const t = useT();
  const entries: { language: string; declined: string | null }[] = [];
  for (const track of tracks) {
    const language = track.language || "und";
    const reason = declinedReason(t, track);
    const existing = entries.find((entry) => entry.language === language);
    if (existing) {
      if (!existing.declined && reason) {
        existing.declined = reason;
      }
    } else {
      entries.push({ language, declined: reason });
    }
  }
  const visible = entries.slice(0, MAX_VISIBLE_CODES);
  const overflow = Math.max(entries.length - MAX_VISIBLE_CODES, 0);
  if (visible.length === 0) {
    return null;
  }
  return (
    <div id={`subtitle-badges-${id}`} className="flex flex-wrap items-center gap-1">
      <HeroIcon name="hero-language" className="h-3.5 w-3.5 shrink-0 opacity-50" />
      {visible.map((entry) => (
        <span
          key={entry.language}
          data-subtitle-code={entry.language}
          data-subtitle-sync={entry.declined ? "declined" : undefined}
          title={entry.declined ?? undefined}
          className={`badge badge-xs ${entry.declined ? "badge-warning" : "badge-outline"}`}
        >
          {entry.language.toUpperCase()}
        </span>
      ))}
      {overflow > 0 && <span className="badge badge-xs badge-ghost">+{overflow}</span>}
    </div>
  );
}

function originLabel(t: T, origin: string): string {
  switch (origin) {
    case "embedded":
      return t.pt("subtitle origin", "Embedded");
    case "provider":
      return t.pt("subtitle origin", "Downloaded");
    case "sidecar":
      return t.pt("subtitle origin", "Sidecar");
    case "upload":
      return t.pt("subtitle origin", "Uploaded");
    default:
      return t("Unknown");
  }
}

function originClass(origin: string): string {
  switch (origin) {
    case "embedded":
      return "badge-ghost";
    case "provider":
      return "badge-info";
    case "sidecar":
      return "badge-neutral";
    case "upload":
      return "badge-success";
    default:
      return "badge-ghost";
  }
}

function scoreBadgeClass(score: number): string {
  if (score >= 95) {
    return "badge-success";
  }
  if (score >= 75) {
    return "badge-warning";
  }
  return "badge-ghost";
}

/** `SubtitleEvents.search_error_message/1`: the top-level search failures Elixir can return. */
function searchErrorMessage(t: T, error: unknown): string {
  const status =
    error instanceof Error && "status" in error
      ? Number((error as { status?: unknown }).status)
      : null;
  switch (status) {
    case 404:
      return t("That file is no longer in the library.");
    case 422:
      return t("This file has no hash or metadata IDs to search with.");
    case 503:
      return t("Every provider failed");
    default:
      return t("The search could not be completed. Check the server logs for details.");
  }
}

/** `subtitle_badges/1` for a file: the languages of its subtitle tracks. */
export function SubtitleTrackBadges({ fileId }: { fileId: string }) {
  const tracks = useQuery(subtitleTracksQuery(fileId)).data ?? [];
  return tracks.length > 0 ? <SubtitleBadges tracks={tracks} id={fileId} /> : null;
}

/** The button that opens a file's subtitle manager. */
export function SubtitleButton({
  file,
  canEdit,
  buttonId,
  className = "btn btn-ghost btn-sm btn-square",
  iconClassName = "size-4",
}: {
  file: SubtitleTrackFile;
  canEdit: boolean;
  buttonId: string;
  className?: string;
  iconClassName?: string;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  return (
    <>
      <button
        id={buttonId}
        type="button"
        className={className}
        aria-label={t("Manage subtitles")}
        title={t("Subtitles")}
        onClick={() => setOpen(true)}
      >
        <HeroIcon name="hero-language" className={iconClassName} />
      </button>
      {open && <SubtitleManager file={file} canEdit={canEdit} onClose={() => setOpen(false)} />}
    </>
  );
}

type Mode = "manage" | "search" | "upload";

function SubtitleManager({
  file,
  canEdit,
  onClose,
}: {
  file: SubtitleTrackFile;
  canEdit: boolean;
  onClose: () => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const tracksQuery = useQuery(subtitleTracksQuery(file.id));
  const tracks = tracksQuery.data ?? [];
  const [mode, setMode] = useState<Mode>("manage");
  const [flash, setFlash] = useState<Flash | null>(null);

  const refreshTracks = () =>
    queryClient.invalidateQueries({ queryKey: subtitleKeys.tracks(file.id) });

  const remove = useMutation({
    mutationFn: (trackRef: string) => deleteSubtitle(trackRef),
    onMutate: () => setFlash(null),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Subtitle deleted successfully") });
      void refreshTracks();
    },
    onError: (e) => {
      setFlash({
        kind: "error",
        text: t("Failed to delete subtitle: %{reason}", {
          reason: failureMessage(e) ?? t("unknown error"),
        }),
      });
      void refreshTracks();
    },
  });

  const rescan = useMutation({
    mutationFn: () => rescanSubtitles(file.id),
    onMutate: () => setFlash({ kind: "info", text: t("Checking for subtitle files on disk...") }),
    onSuccess: (tally) => {
      setFlash({
        kind: "info",
        text: t("Rescan complete: %{adopted} adopted, %{removed} removed", {
          adopted: tally.adopted,
          removed: tally.reaped,
        }),
      });
      void refreshTracks();
    },
    onError: (e) => {
      setFlash({
        kind: "error",
        text: failureMessage(e) ?? t("Subtitle rescan failed unexpectedly"),
      });
    },
  });

  const resync = useMutation({
    mutationFn: (trackRef: string) =>
      resyncSubtitle({ media_file_id: file.id, track_ref: trackRef }),
    onMutate: () => setFlash(null),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Re-syncing this subtitle in the background.") });
      void refreshTracks();
    },
    onError: () => setFlash({ kind: "error", text: t("Could not start the re-sync.") }),
  });

  if (mode === "search") {
    return (
      <SubtitleSearchModal
        file={file}
        onClose={() => {
          setFlash(null);
          setMode("manage");
        }}
        onDownloaded={() => {
          setMode("manage");
          setFlash({ kind: "info", text: t("Subtitle downloaded successfully") });
          void refreshTracks();
        }}
      />
    );
  }

  if (mode === "upload") {
    return (
      <SubtitleUploadModal
        file={file}
        onClose={() => {
          setFlash(null);
          setMode("manage");
        }}
        onUploaded={() => {
          setMode("manage");
          setFlash({ kind: "info", text: t("Subtitle uploaded") });
          void refreshTracks();
        }}
      />
    );
  }

  return (
    <div
      id="subtitle-manage-modal"
      className="modal modal-bottom sm:modal-middle modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="subtitle-manage-title"
    >
      <div className="modal-box flex max-h-[92dvh] max-w-none flex-col overflow-hidden p-0 sm:max-h-[85vh] sm:max-w-2xl">
        <div className="border-b border-base-300 bg-base-100 p-4 sm:p-6">
          <div className="flex items-start justify-between gap-4">
            <div className="min-w-0">
              <h3 id="subtitle-manage-title" className="text-xl font-bold sm:text-2xl">
                {t("Subtitles")}
              </h3>
              <p className="mt-1 truncate text-sm text-base-content/70" title={displayPath(file)}>
                {displayName(t, file)}
              </p>
            </div>
            <button
              type="button"
              className="btn btn-ghost btn-circle btn-sm shrink-0"
              aria-label={t("Close")}
              onClick={onClose}
            >
              <HeroIcon name="hero-x-mark" className="size-6" />
            </button>
          </div>
        </div>

        <div id="subtitle-manage-body" className="flex-1 overflow-y-auto p-4 sm:p-6">
          {flash && (
            <div
              role={flash.kind === "error" ? "alert" : "status"}
              className={`alert alert-soft mb-4 ${flash.kind === "error" ? "alert-error" : "alert-success"}`}
            >
              <span>{flash.text}</span>
              <button
                type="button"
                className="btn btn-ghost btn-xs"
                aria-label={t("Dismiss")}
                onClick={() => setFlash(null)}
              >
                <HeroIcon name="hero-x-mark" className="size-4" />
              </button>
            </div>
          )}
          {tracksQuery.isPending ? (
            <span className="loading loading-spinner loading-md" role="status" />
          ) : tracks.length === 0 ? (
            <p className="text-sm italic text-base-content/60">
              {t("No subtitle tracks for this file yet.")}
            </p>
          ) : (
            <div>
              {tracks.map((track) => (
                <SubtitleTrackRow
                  key={`${displayRef(track)}`}
                  fileId={file.id}
                  track={track}
                  canEdit={canEdit}
                  resyncing={resync.isPending && resync.variables === displayRef(track)}
                  onDelete={(trackRef) => {
                    if (window.confirm(t("Delete this subtitle file?"))) {
                      remove.mutate(trackRef);
                    }
                  }}
                  onResync={(trackRef) => resync.mutate(trackRef)}
                  onFlash={setFlash}
                />
              ))}
            </div>
          )}
        </div>

        {canEdit && (
          <div
            id="subtitle-manage-actions"
            className="flex flex-col gap-2 border-t border-base-300 bg-base-200/50 px-4 py-3 sm:flex-row sm:px-6"
          >
            <button
              id="subtitle-manage-search"
              type="button"
              className="btn btn-primary btn-sm btn-block sm:w-auto sm:flex-1"
              onClick={() => {
                setFlash(null);
                setMode("search");
              }}
            >
              <HeroIcon name="hero-magnifying-glass" className="size-4" />{" "}
              {t.pt("search", "Search")}
            </button>
            <button
              id="subtitle-manage-upload"
              type="button"
              className="btn btn-sm btn-block sm:w-auto sm:flex-1"
              onClick={() => {
                setFlash(null);
                setMode("upload");
              }}
            >
              <HeroIcon name="hero-arrow-up-tray" className="size-4" /> {t("Upload")}
            </button>
            <button
              id="subtitle-manage-rescan"
              type="button"
              className="btn btn-ghost btn-sm btn-block sm:w-auto sm:flex-1"
              disabled={rescan.isPending}
              onClick={() => rescan.mutate()}
            >
              <HeroIcon name="hero-arrow-path" className="size-4" /> {t("Rescan")}
            </button>
          </div>
        )}
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}

function displayRef(track: SubtitleTrack): string {
  return String(track.track_id);
}

function SubtitleTrackRow({
  fileId,
  track,
  canEdit,
  resyncing,
  onDelete,
  onResync,
  onFlash,
}: {
  fileId: string;
  track: SubtitleTrack;
  canEdit: boolean;
  resyncing: boolean;
  onDelete: (trackRef: string) => void;
  onResync: (trackRef: string) => void;
  onFlash: (flash: Flash | null) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const trackRef = displayRef(track);
  const cacheKey = subtitleKeys.offset(fileId, trackRef);
  const initial = queryClient.getQueryData<number>(cacheKey) ?? track.offset_ms ?? 0;
  const [offset, setOffset] = useState(initial);
  const [text, setText] = useState(String(initial));

  const saveOffset = useMutation({
    mutationFn: (value: number) =>
      setSubtitleOffset({ media_file_id: fileId, track_ref: trackRef, offset_ms: value }),
    onSuccess: (data, value) => {
      const stored = data?.offset_ms ?? value;
      setOffset(stored);
      setText(String(stored));
      queryClient.setQueryData(cacheKey, stored);
      onFlash(null);
    },
    onError: () => {
      setText(String(offset));
      onFlash({
        kind: "error",
        text: t("Offset must be between -%{max} and %{max} milliseconds", { max: MAX_OFFSET_MS }),
      });
    },
  });

  const storeOffset = (value: number) => {
    if (!Number.isInteger(value)) {
      setText(String(offset));
      onFlash({ kind: "error", text: t("Offset must be a whole number of milliseconds") });
      return;
    }
    if (Math.abs(value) > MAX_OFFSET_MS) {
      setText(String(offset));
      onFlash({
        kind: "error",
        text: t("Offset must be between -%{max} and %{max} milliseconds", { max: MAX_OFFSET_MS }),
      });
      return;
    }
    saveOffset.mutate(value);
  };

  const commitText = () => {
    const raw = text.trim();
    const parsed = Number(raw);
    if (raw === "" || !Number.isInteger(parsed)) {
      setText(String(offset));
      onFlash({ kind: "error", text: t("Offset must be a whole number of milliseconds") });
      return;
    }
    if (parsed === offset) {
      setText(String(offset));
      return;
    }
    storeOffset(parsed);
  };

  const resyncMessage = resyncLabel(t, track.resync_state);

  return (
    <div className="flex flex-col gap-2 border-b border-base-300 py-2 last:border-0 sm:flex-row sm:items-center sm:justify-between">
      <div className="flex min-w-0 flex-wrap items-center gap-2">
        <span className="badge badge-outline badge-sm">{track.language}</span>
        <span className="truncate text-sm">{track.title}</span>
        <span className="text-xs uppercase opacity-60">{track.format}</span>
        <span className={`badge badge-sm ${originClass(track.origin)}`}>
          {originLabel(t, track.origin)}
        </span>
      </div>

      {!canEdit && offset !== 0 && (
        <span
          id={`subtitle-offset-${fileId}-${trackRef}`}
          className="text-xs opacity-70 sm:shrink-0"
        >
          {t("Offset %{offset} ms", { offset })}
        </span>
      )}

      {canEdit && (
        <div className="flex flex-wrap items-center gap-1 sm:shrink-0">
          <form
            id={`subtitle-offset-form-${fileId}-${trackRef}`}
            className="join"
            onSubmit={(e) => {
              e.preventDefault();
              commitText();
            }}
          >
            <button
              type="button"
              className="btn join-item btn-xs"
              title={t("Show subtitles 100 ms earlier")}
              aria-label={t("Show subtitles 100 ms earlier")}
              onClick={() => storeOffset(offset - 100)}
            >
              <HeroIcon name="hero-minus" className="size-3" />
            </button>
            <input
              type="number"
              name="offset_ms"
              value={text}
              step="50"
              className="input join-item input-xs input-bordered w-20 text-center"
              aria-label={t("Subtitle offset in milliseconds")}
              onChange={(e) => setText(e.target.value)}
              onBlur={commitText}
            />
            <button
              type="button"
              className="btn join-item btn-xs"
              title={t("Show subtitles 100 ms later")}
              aria-label={t("Show subtitles 100 ms later")}
              onClick={() => storeOffset(offset + 100)}
            >
              <HeroIcon name="hero-plus" className="size-3" />
            </button>
          </form>

          <span className="w-6 text-xs opacity-50">ms</span>

          <button
            id={`resync-subtitle-${fileId}-${trackRef}`}
            type="button"
            className="btn btn-ghost btn-xs"
            title={t("Auto-sync this subtitle to the audio")}
            disabled={resyncing}
            onClick={() => onResync(trackRef)}
          >
            {resyncing ? (
              <span className="loading loading-spinner loading-xs" />
            ) : (
              <HeroIcon name="hero-arrow-path" className="size-3" />
            )}{" "}
            {t("Auto-sync")}
          </button>

          {resyncMessage && (
            <span id={`resync-state-${fileId}-${trackRef}`} className="text-xs opacity-70">
              {resyncMessage}
            </span>
          )}

          {track.origin !== "embedded" && (
            <button
              id={`delete-subtitle-${fileId}-${trackRef}`}
              type="button"
              className="btn btn-ghost btn-xs text-error"
              title={t("Delete subtitle")}
              aria-label={t("Delete subtitle")}
              onClick={() => onDelete(trackRef)}
            >
              <HeroIcon name="hero-trash" className="size-4" />
            </button>
          )}
        </div>
      )}
    </div>
  );
}

type SearchState =
  | { kind: "idle" }
  | { kind: "searching" }
  | { kind: "error"; message: string }
  | { kind: "loaded"; results: SubtitleSearchCandidate[]; providers: SubtitleSearchProvider[] };

function SubtitleSearchModal({
  file,
  onClose,
  onDownloaded,
}: {
  file: SubtitleTrackFile;
  onClose: () => void;
  onDownloaded: () => void;
}) {
  const t = useT();
  const [selected, setSelected] = useState<string[]>(["en"]);
  const [showMore, setShowMore] = useState(false);
  const [state, setState] = useState<SearchState>({ kind: "idle" });
  const [downloadError, setDownloadError] = useState<string | null>(null);

  const toggleLanguage = (code: string, checked: boolean) => {
    setSelected((current) =>
      checked
        ? current.includes(code)
          ? current
          : [...current, code]
        : current.filter((c) => c !== code),
    );
  };

  const search = useMutation({
    mutationFn: (languages: string[]) => searchSubtitles(file.id, languages),
    onSuccess: (data) =>
      setState({ kind: "loaded", results: data.results, providers: data.providers }),
    onError: (error) => setState({ kind: "error", message: searchErrorMessage(t, error) }),
  });

  const download = useMutation({
    mutationFn: (candidate: SubtitleSearchCandidate) => downloadSubtitle(file.id, candidate.token),
    onSuccess: onDownloaded,
    onError: (error) =>
      setDownloadError(
        t("Subtitle download failed: %{reason}", {
          reason: failureMessage(error) ?? t("check the server logs for details."),
        }),
      ),
  });

  const performSearch = () => {
    if (selected.length === 0 || search.isPending) {
      return;
    }
    setDownloadError(null);
    setState({ kind: "searching" });
    search.mutate(selected);
  };

  const commonCodes: readonly string[] = COMMON_SUBTITLE_LANGUAGES;
  const extraChips = selected
    .filter((code) => !commonCodes.includes(code))
    .map((code) => [code, subtitleLanguageName(code)] as const);
  const chips: (readonly [string, string])[] = [
    ...COMMON_SUBTITLE_LANGUAGES.map((code) => [code, subtitleLanguageName(code)] as const),
    ...extraChips,
  ];
  const chipCodes = chips.map(([code]) => code);
  const more = SUBTITLE_LANGUAGES.filter(([code]) => !chipCodes.includes(code));

  return (
    <div
      id="subtitle-search-modal"
      className="modal modal-bottom sm:modal-middle modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="subtitle-search-title"
    >
      <div className="modal-box flex max-h-[92dvh] max-w-none flex-col overflow-hidden p-0 sm:max-h-[85vh] sm:max-w-3xl">
        <div className="border-b border-base-300 bg-base-100 p-4 sm:p-6">
          <div className="flex items-start justify-between gap-4">
            <div className="min-w-0">
              <h3 id="subtitle-search-title" className="text-xl font-bold sm:text-2xl">
                {t("Search Subtitles")}
              </h3>
              <p className="mt-1 truncate text-sm text-base-content/70" title={displayPath(file)}>
                {displayName(t, file)}
              </p>
            </div>
            <button
              type="button"
              className="btn btn-ghost btn-circle btn-sm shrink-0"
              aria-label={t("Close")}
              onClick={onClose}
            >
              <HeroIcon name="hero-x-mark" className="size-6" />
            </button>
          </div>
        </div>

        <div className="border-b border-base-300 bg-base-200/50 px-4 py-3 sm:px-6">
          <form
            id="subtitle-language-form"
            className="flex flex-wrap items-center gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              performSearch();
            }}
          >
            {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
            <div className="filter" role="group" aria-label={t("Subtitle languages")}>
              <button
                type="button"
                className="btn btn-square btn-sm filter-reset"
                aria-label={t("Clear selected languages")}
                onClick={() => setSelected([])}
              >
                ×
              </button>
              {chips.map(([code, label]) => (
                <input
                  key={code}
                  className="btn btn-sm"
                  type="checkbox"
                  name="languages[]"
                  value={code}
                  aria-label={label}
                  checked={selected.includes(code)}
                  onChange={(e) => toggleLanguage(code, e.target.checked)}
                />
              ))}
              {more.map(([code, label]) => (
                <input
                  key={code}
                  className={`btn btn-sm ${showMore ? "" : "hidden"}`}
                  type="checkbox"
                  name="languages[]"
                  value={code}
                  aria-label={label}
                  checked={selected.includes(code)}
                  onChange={(e) => toggleLanguage(code, e.target.checked)}
                />
              ))}
            </div>

            <button
              id="subtitle-language-more-toggle"
              type="button"
              className="btn btn-ghost btn-sm"
              aria-expanded={showMore}
              aria-controls="subtitle-language-form"
              onClick={() => setShowMore(!showMore)}
            >
              {showMore ? t("Show fewer") : t("+%{count} more", { count: more.length })}
              <HeroIcon name="hero-chevron-down" className="size-4" />
            </button>

            <div className="flex-1" />

            <button
              id="subtitle-search-submit"
              type="submit"
              className="btn btn-primary btn-sm btn-block sm:w-auto"
              disabled={state.kind === "searching" || selected.length === 0}
            >
              {state.kind === "searching" ? (
                <>
                  <span className="loading loading-spinner loading-sm" /> {t("Searching")}
                </>
              ) : (
                <>
                  <HeroIcon name="hero-magnifying-glass" className="size-4" />{" "}
                  {t.pt("search", "Search")}
                </>
              )}
            </button>
          </form>
        </div>

        <div id="subtitle-search-body" className="flex-1 overflow-y-auto p-4 sm:p-6">
          {downloadError && (
            <div role="alert" className="alert alert-error mb-4">
              <HeroIcon name="hero-exclamation-circle" className="size-5 shrink-0" />
              <span>{downloadError}</span>
            </div>
          )}
          {state.kind === "idle" && (
            <div className="flex flex-col items-center justify-center py-16 text-center">
              <HeroIcon name="hero-language" className="mb-4 size-16 text-base-content/20" />
              <h3 className="mb-2 text-xl font-semibold text-base-content/70">
                {t("Choose one or more languages")}
              </h3>
              <p className="max-w-sm text-base-content/50">
                {t("Then run a search to see what your providers have for this file.")}
              </p>
            </div>
          )}

          {state.kind === "searching" && (
            <div className="flex flex-col gap-3">
              {Array.from({ length: 5 }, (_, i) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: identical placeholder skeletons; the position is their only identity
                <div key={i} className="skeleton h-16 w-full" />
              ))}
            </div>
          )}

          {state.kind === "error" && (
            <div className="alert alert-error">
              <HeroIcon name="hero-exclamation-circle" className="size-5 shrink-0" />
              <div className="flex-1">
                <div className="font-medium">{t("Search failed")}</div>
                <div className="text-sm opacity-80">{state.message}</div>
              </div>
              <button
                type="button"
                className="btn btn-sm"
                disabled={selected.length === 0}
                onClick={performSearch}
              >
                {t("Retry")}
              </button>
            </div>
          )}

          {state.kind === "loaded" && (
            <SearchResults
              results={state.results}
              providers={state.providers}
              canRetry={selected.length > 0}
              onRetry={performSearch}
              downloadingToken={download.isPending ? (download.variables?.token ?? null) : null}
              downloadDisabled={download.isPending}
              onDownload={(candidate) => {
                setDownloadError(null);
                download.mutate(candidate);
              }}
            />
          )}
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}

function ProviderFailureBanner({
  failed,
  total,
}: {
  failed: SubtitleSearchProvider[];
  total: number;
}) {
  const t = useT();
  if (failed.length === 0) {
    return null;
  }
  return (
    <div className="alert alert-warning mb-4">
      <HeroIcon name="hero-exclamation-triangle" className="size-5 shrink-0" />
      <div className="flex-1">
        <div className="text-sm font-medium">
          {t("%{failed} of %{total} providers failed", { failed: failed.length, total })}
        </div>
        <ul className="mt-1 text-xs opacity-80">
          {failed.map((provider) => (
            <li key={provider.name}>
              {provider.name}: {provider.error}
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}

function SearchResults({
  results,
  providers,
  canRetry,
  onRetry,
  downloadingToken,
  downloadDisabled,
  onDownload,
}: {
  results: SubtitleSearchCandidate[];
  providers: SubtitleSearchProvider[];
  canRetry: boolean;
  onRetry: () => void;
  downloadingToken: string | null;
  downloadDisabled: boolean;
  onDownload: (candidate: SubtitleSearchCandidate) => void;
}) {
  const t = useT();
  const failed = providers.filter((provider) => provider.error);

  if (providers.length === 0) {
    return (
      <div className="flex flex-col items-center justify-center py-16 text-center">
        <HeroIcon name="hero-cog-6-tooth" className="mb-4 size-16 text-base-content/20" />
        <h3 className="mb-2 text-xl font-semibold text-base-content/70">
          {t("No subtitle providers configured")}
        </h3>
        <p className="mb-4 max-w-sm text-base-content/50">
          {t("Add a provider before searching. Nothing is enabled and healthy right now.")}
        </p>
        <Link to="/admin/subtitle-providers" className="btn btn-primary btn-sm">
          {t("Configure providers")}
        </Link>
      </div>
    );
  }

  if (results.length === 0 && providers.every((provider) => provider.error)) {
    return (
      <div className="alert alert-error">
        <HeroIcon name="hero-exclamation-circle" className="size-5 shrink-0" />
        <div className="flex-1">
          <div className="font-medium">{t("Every provider failed")}</div>
          <ul className="mt-1 text-sm opacity-80">
            {providers.map((provider) => (
              <li key={provider.name}>
                {provider.name}: {provider.error}
              </li>
            ))}
          </ul>
        </div>
        <button type="button" className="btn btn-sm" disabled={!canRetry} onClick={onRetry}>
          {t("Retry")}
        </button>
      </div>
    );
  }

  if (results.length === 0) {
    return (
      <>
        <ProviderFailureBanner failed={failed} total={providers.length} />
        <div className="flex flex-col items-center justify-center py-16 text-center">
          <HeroIcon name="hero-magnifying-glass" className="mb-4 size-16 text-base-content/20" />
          <h3 className="mb-2 text-xl font-semibold text-base-content/70">
            {t("No subtitles found")}
          </h3>
          <p className="max-w-sm text-base-content/50">
            {t("Your providers answered but had nothing for this file. Try more languages.")}
          </p>
        </div>
      </>
    );
  }

  return (
    <>
      <ProviderFailureBanner failed={failed} total={providers.length} />
      <ul className="list rounded-box bg-base-100">
        {results.map((result, index) => {
          const name = subtitleLanguageName(result.language);
          return (
            <li
              // biome-ignore lint/suspicious/noArrayIndexKey: providers can return the same token twice; the results list is a read-only snapshot of one search
              key={`${result.token}-${index}`}
              className="list-row transition-colors hover:bg-base-200/50"
            >
              <div className="list-col-grow flex min-w-0 flex-col gap-3 sm:flex-row sm:items-center">
                <div className="min-w-0 flex-1">
                  <div className="truncate font-medium">{result.release_name || name}</div>
                  <div className="mt-1 flex flex-wrap items-center gap-1.5">
                    <span className="badge badge-sm">{name}</span>
                    <span className="badge badge-ghost badge-sm">{result.format}</span>
                    {result.provider_name && (
                      <span className="badge badge-ghost badge-sm">{result.provider_name}</span>
                    )}
                    {result.hash_match && (
                      <span className="badge badge-success badge-sm">{t("Exact match")}</span>
                    )}
                    {result.hearing_impaired && (
                      <span className="tooltip" data-tip={t("Includes hearing impaired captions")}>
                        <span className="badge badge-outline badge-sm">
                          {t.pt("hearing impaired abbreviation", "HI")}
                        </span>
                      </span>
                    )}
                    <span
                      id={`subtitle-score-badge-${index}`}
                      className={`badge badge-sm ${scoreBadgeClass(result.score)}`}
                      title={t("Score %{score}", { score: result.score })}
                    >
                      {t("Score %{score}", { score: result.score })}
                    </span>
                  </div>
                  <div className="mt-1 flex gap-3 text-xs text-base-content/60">
                    {result.rating != null && <span>★ {result.rating}/10</span>}
                    {result.download_count != null && result.download_count !== 0 && (
                      <span>
                        {t.nt("%{count} download", "%{count} downloads", result.download_count)}
                      </span>
                    )}
                  </div>
                </div>

                <button
                  type="button"
                  id={`subtitle-download-${index}`}
                  className="btn btn-primary btn-sm btn-block sm:w-auto"
                  disabled={downloadDisabled}
                  onClick={() => onDownload(result)}
                >
                  {downloadingToken === result.token ? (
                    <span className="loading loading-spinner loading-xs" />
                  ) : (
                    <>
                      <HeroIcon name="hero-arrow-down-tray" className="size-4" /> {t("Download")}
                    </>
                  )}
                </button>
              </div>
            </li>
          );
        })}
      </ul>
    </>
  );
}

function fileToBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = reader.result;
      if (typeof result !== "string") {
        reject(new Error("could not read file"));
        return;
      }
      resolve(result.slice(result.indexOf(",") + 1));
    };
    reader.onerror = () => reject(reader.error ?? new Error("could not read file"));
    reader.readAsDataURL(file);
  });
}

function SubtitleUploadModal({
  file,
  onClose,
  onUploaded,
}: {
  file: SubtitleTrackFile;
  onClose: () => void;
  onUploaded: () => void;
}) {
  const t = useT();
  const languageId = useId();
  const forcedId = useId();
  const hiId = useId();
  const [language, setLanguage] = useState("en");
  const [forced, setForced] = useState(false);
  const [hearingImpaired, setHearingImpaired] = useState(false);
  const [uploadFile, setUploadFile] = useState<File | null>(null);
  const [error, setError] = useState<string | null>(null);

  const upload = useMutation({
    mutationFn: async () => {
      if (!uploadFile) {
        return Promise.reject(new Error(t("Choose a file first")));
      }
      if (uploadFile.size > MAX_UPLOAD_BYTES) {
        return Promise.reject(new Error(t("That file is larger than 2 MB")));
      }
      const content = await fileToBase64(uploadFile);
      return uploadSubtitle({
        media_file_id: file.id,
        language,
        content_base64: content,
        forced,
        hearing_impaired: hearingImpaired,
      });
    },
    onSuccess: onUploaded,
    onError: (e) =>
      setError(failureMessage(e) ?? (e instanceof Error ? e.message : t("An error occurred"))),
  });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    if (!uploadFile) {
      setError(t("Choose a file first"));
      return;
    }
    if (uploadFile.size > MAX_UPLOAD_BYTES) {
      setError(t("That file is larger than 2 MB"));
      return;
    }
    upload.mutate();
  };

  return (
    <div
      id="subtitle-upload-modal"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="subtitle-upload-title"
    >
      <div className="modal-box max-w-lg">
        <h3 id="subtitle-upload-title" className="mb-1 text-lg font-bold">
          {t("Upload a subtitle")}
        </h3>
        <p className="mb-4 truncate text-sm opacity-60" title={displayPath(file)}>
          {displayName(t, file)}
        </p>

        <form id="subtitle-upload-form" onSubmit={submit}>
          <label htmlFor={languageId} className="mb-4 block w-full">
            <span className="label label-text">{t("Language")}</span>
            <select
              id={languageId}
              name="language"
              className="select select-bordered w-full"
              value={language}
              onChange={(e) => setLanguage(e.target.value)}
            >
              {SUBTITLE_LANGUAGES.map(([code, label]) => (
                <option key={code} value={code}>
                  {label}
                </option>
              ))}
            </select>
          </label>

          <div className="mb-4 flex gap-4">
            <label htmlFor={forcedId} className="label cursor-pointer gap-2">
              <input
                id={forcedId}
                type="checkbox"
                name="forced"
                className="checkbox checkbox-sm"
                checked={forced}
                onChange={(e) => setForced(e.target.checked)}
              />
              <span className="label-text">{t("Forced")}</span>
            </label>
            <label htmlFor={hiId} className="label cursor-pointer gap-2">
              <input
                id={hiId}
                type="checkbox"
                name="hearing_impaired"
                className="checkbox checkbox-sm"
                checked={hearingImpaired}
                onChange={(e) => setHearingImpaired(e.target.checked)}
              />
              <span className="label-text">{t("Hearing impaired")}</span>
            </label>
          </div>

          <div className="mb-4 rounded-lg border-2 border-dashed border-base-300 p-6 text-center">
            <input
              id="subtitle-upload-file"
              type="file"
              accept=".srt,.ass,.ssa,.vtt"
              className="file-input file-input-bordered w-full"
              onChange={(e) => {
                setError(null);
                setUploadFile(e.target.files?.[0] ?? null);
              }}
            />
            <p className="mt-2 text-xs opacity-60">{t("SRT, ASS, SSA or VTT, up to 2 MB")}</p>
            {uploadFile && <p className="mt-2 truncate text-sm">{uploadFile.name}</p>}
          </div>

          {error && (
            <div role="alert" className="alert alert-error mb-4">
              <span>{error}</span>
            </div>
          )}

          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("Cancel")}
            </button>
            <button type="submit" className="btn btn-primary" disabled={upload.isPending}>
              {t("Upload")}
            </button>
          </div>
        </form>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}
