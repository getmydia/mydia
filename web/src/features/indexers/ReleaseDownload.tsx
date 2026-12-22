import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useEventPayload } from "../../app/events";
import { posterUrl } from "../../app/media";
import { flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { errorText } from "../accounts/adminUi";
import { type GrabEventTopic, grabEventPayload } from "../downloads/api";
import { HeroIcon } from "../library/HeroIcon";
import { AddConfigFields, useAddConfig, useCandidateLibraries } from "../metadata/AddConfigFields";
import {
  type AddableItem,
  type AddMediaConfig,
  addMedia,
  type DiscoverMediaType,
} from "../metadata/libraryApi";
import {
  categoriesQuery,
  type IndexerSearchResult,
  type ManualSearchResult,
  manualGrab,
} from "./api";
import { formatSize, type Translate } from "./presentation";

type MetadataMatch = components["schemas"]["ReleaseMatch"]["matches"][number];

/** The release being added, with the settings its dialog was confirmed with. */
type Pending = {
  result: IndexerSearchResult;
  mediaType: DiscoverMediaType;
  config: AddMediaConfig;
};

type Step =
  | { kind: "configure"; row: ManualSearchResult }
  /** Matching and adding, shown by the row's spinner alone. */
  | { kind: "adding" }
  | { kind: "ambiguous"; matches: MetadataMatch[] }
  | { kind: "manual"; hint: string }
  | { kind: "retry"; message: string };

const matchKey = (match: MetadataMatch) => `${match.provider}:${match.provider_id}`;
const matchTitle = (match: MetadataMatch) => match.title ?? match.name ?? "";

/**
 * `SearchLive`'s add-and-download flow: the download dialog, the match of the
 * release to a title (asking which one when it is not certain), the add to the
 * library and the grab. One release at a time.
 */
export function useReleaseDownload() {
  const t = useT();
  const queryClient = useQueryClient();
  const [step, setStep] = useState<Step | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const [selecting, setSelecting] = useState<string | null>(null);
  // The grabs this page started, by download id: the grab answers before the
  // client does, and its outcome arrives as an event naming only the id. An
  // event that beats the answer waits in `early`.
  const titles = useRef(new Map<string, string>());
  const early = useRef(new Map<string, () => void>());

  const finish = () => {
    setStep(null);
    setPending(null);
    setSelecting(null);
  };

  const onGrabEvent = (topic: GrabEventTopic, payload: unknown) => {
    const event = grabEventPayload(payload);
    if (!event) {
      return;
    }
    const report = () => {
      const title = titles.current.get(event.download_id) ?? "";
      titles.current.delete(event.download_id);
      flash(...grabFlash(t, topic, title, event.reason));
    };
    if (titles.current.has(event.download_id)) {
      report();
    } else if (pending) {
      early.current.set(event.download_id, report);
    }
  };
  useEventPayload("download.grab_completed", (payload) =>
    onGrabEvent("download.grab_completed", payload),
  );
  useEventPayload("download.grab_failed", (payload) =>
    onGrabEvent("download.grab_failed", payload),
  );
  useEventPayload("download.grab_duplicate", (payload) =>
    onGrabEvent("download.grab_duplicate", payload),
  );

  /** Adds the title, or finds it in the library, then grabs the release for it. */
  const add = async (item: AddableItem, { result, config }: Pending) => {
    const added = await addMedia(item, { ...config, searchNow: false, episodesInline: true });
    if (added.kind === "error") {
      return added;
    }
    const { media } = added;
    if (!media) {
      return { kind: "error", code: "generic", message: t("Unknown") } as const;
    }
    void queryClient.invalidateQueries({ queryKey: ["library"] });
    early.current.clear();
    try {
      const { download } = await manualGrab({
        result,
        media_item_id: media.id,
        // A new title downloads into the library picked for it; one that was
        // there already keeps its own.
        ...(added.kind === "created" && config.libraryPathId
          ? { library_path_id: config.libraryPathId }
          : {}),
      });
      titles.current.set(download.id, media.title);
      early.current.get(download.id)?.();
    } catch (error) {
      const reason = errorText(error, t("Unknown error"));
      flash(...grabFlash(t, "download.grab_failed", media.title, reason));
    }
    return null;
  };

  const addErrorMessage = (code: string, message: string) => {
    switch (code) {
      case "metadata":
        return t("Metadata provider error: Failed to fetch details");
      case "restricted":
        return t("This title is outside what your account is allowed to access.");
      case "forbidden":
        return t("You do not have permission to add media items");
      default:
        return t("Failed to add to library: %{reason}", { reason: serverText(message) });
    }
  };

  /** `ReleaseAdd.add_release_to_library/4`. */
  const addRelease = async (release: Pending) => {
    setPending(release);
    setStep({ kind: "adding" });
    const { data } = await api
      .POST("/api/v1/metadata/release-match", {
        body: { title: release.result.title, media_type: release.mediaType },
      })
      .catch(() => ({ data: undefined }));
    if (!data) {
      setStep({ kind: "retry", message: t("Metadata provider error: Search failed") });
      return;
    }
    const [match] = data.matches;
    if (data.outcome === "ambiguous") {
      setStep({ kind: "ambiguous", matches: data.matches });
      return;
    }
    if (data.outcome !== "matched" || !match) {
      setStep({ kind: "manual", hint: data.search_hint });
      if (data.outcome === "no_match") {
        flash("error", t("Could not find matching media automatically"));
      }
      return;
    }
    const failure = await add(match, release);
    if (failure?.code === "metadata") {
      setStep({ kind: "retry", message: addErrorMessage(failure.code, failure.message) });
      return;
    }
    finish();
    if (failure) {
      flash("error", addErrorMessage(failure.code, failure.message));
    }
  };

  /** Adds the match picked in a dialog, which stays open when that fails. */
  const pick = async (match: MetadataMatch) => {
    if (!pending || selecting) {
      return;
    }
    setSelecting(matchKey(match));
    const failure = await add(match, pending);
    if (failure) {
      setSelecting(null);
      flash("error", addErrorMessage(failure.code, failure.message));
      return;
    }
    finish();
  };

  const open = (row: ManualSearchResult) => {
    if (pending) {
      flash("error", t("Another release is still being added. Try again when it finishes."));
      return;
    }
    setStep({ kind: "configure", row });
  };

  const spinning = step?.kind === "adding" || step?.kind === "ambiguous" || selecting !== null;
  return {
    open,
    /** The download URL of the row that shows a spinner. */
    addingUrl: spinning ? pending?.result.download_url : undefined,
    dialogs: (
      <>
        {step?.kind === "configure" && (
          <DownloadDialog
            row={step.row}
            onClose={() => setStep(null)}
            onSubmit={(mediaType, config) =>
              void addRelease({ result: step.row.result, mediaType, config })
            }
          />
        )}
        {step?.kind === "ambiguous" && (
          <Dialog
            id="disambiguation-dialog"
            className="max-w-4xl"
            title={t("Multiple Matches Found")}
          >
            <p className="mb-4 text-sm text-base-content/70">
              {t("We found multiple metadata matches. Please select the correct one:")}
            </p>
            <MatchGrid matches={step.matches} selecting={selecting} onPick={pick} />
            <CancelAction disabled={selecting !== null} onClick={finish} />
          </Dialog>
        )}
        {step?.kind === "manual" && pending && (
          <ManualMatchDialog
            release={pending}
            hint={step.hint}
            selecting={selecting}
            onPick={pick}
            onClose={finish}
          />
        )}
        {step?.kind === "retry" && pending && (
          <Dialog
            id="release-retry-dialog"
            title={
              <>
                <HeroIcon
                  name="exclamation-triangle"
                  className="inline-block h-6 w-6 text-warning"
                />{" "}
                {t("Metadata Provider Error")}
              </>
            }
          >
            <p className="mb-2 text-sm text-base-content/70">{step.message}</p>
            <p className="mb-4 text-sm text-base-content/60">
              {t("This may be a temporary issue. Would you like to try again?")}
            </p>
            <div className="modal-action">
              <button type="button" className="btn btn-ghost" onClick={finish}>
                {t("Cancel")}
              </button>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => void addRelease(pending)}
              >
                <HeroIcon name="arrow-path" className="h-4 w-4" /> {t("Retry")}
              </button>
            </div>
          </Dialog>
        )}
      </>
    ),
  };
}

/** The flash a grab's outcome leaves (`SearchLive`'s `:trigger_download`). */
function grabFlash(
  t: Translate,
  topic: GrabEventTopic,
  title: string,
  reason = "",
): ["info" | "error", string] {
  if (topic === "download.grab_completed") {
    return [
      "info",
      t("%{title} added to library and download started. View in Downloads queue.", { title }),
    ];
  }
  if (topic === "download.grab_duplicate") {
    return [
      "info",
      reason === "already_have_files"
        ? t("%{title} added to library. You already have these files.", { title })
        : t("%{title} added to library. Download already in progress.", { title }),
    ];
  }
  // `Grabber.format_error/1`'s texts.
  if (reason === "No download clients are configured") {
    return [
      "error",
      t(
        "%{title} added to library, but no download clients are configured. Please configure a download client in settings.",
        { title },
      ),
    ];
  }
  const client = reason.match(/^Download client not found: (.*)$/)?.[1];
  return [
    "error",
    client !== undefined
      ? t("%{title} added to library, but download client '%{client}' not found.", {
          title,
          client,
        })
      : t("%{title} added to library, but download failed: %{reason}", {
          title,
          reason: reason.replace(/^Download client error: /, ""),
        }),
  ];
}

/** A modal of the search page. Without `onClose` only its own buttons close it. */
export function Dialog({
  id,
  title,
  className = "",
  onClose,
  children,
}: {
  id: string;
  title: ReactNode;
  className?: string;
  onClose?: () => void;
  children: ReactNode;
}) {
  const t = useT();
  useEffect(() => {
    if (!onClose) {
      return;
    }
    const onKey = (event: KeyboardEvent) => event.key === "Escape" && onClose();
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose]);
  return (
    <div
      id={id}
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby={`${id}-title`}
    >
      <div className={`modal-box ${className}`}>
        {onClose && (
          <button
            type="button"
            className="btn btn-circle btn-ghost btn-sm absolute right-2 top-2"
            onClick={onClose}
            aria-label={t("Close")}
          >
            <HeroIcon name="x-mark" className="h-5 w-5" />
          </button>
        )}
        <h3 id={`${id}-title`} className="mb-4 break-words pr-8 text-lg font-bold">
          {title}
        </h3>
        {children}
      </div>
      {onClose && (
        // biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity)
        // biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity)
        <div className="modal-backdrop" onClick={onClose} />
      )}
    </div>
  );
}

function CancelAction({ disabled, onClick }: { disabled: boolean; onClick: () => void }) {
  const t = useT();
  return (
    <div className="modal-action">
      <button type="button" className="btn btn-ghost" disabled={disabled} onClick={onClick}>
        {t("Cancel")}
      </button>
    </div>
  );
}

/** The `#download-modal`: which type and library the release goes to, and how it is added. */
function DownloadDialog({
  row: { result, release_type },
  onSubmit,
  onClose,
}: {
  row: ManualSearchResult;
  onSubmit: (mediaType: DiscoverMediaType, config: AddMediaConfig) => void;
  onClose: () => void;
}) {
  const t = useT();
  const libraries = useCandidateLibraries();
  const categories = useQuery(categoriesQuery());
  const [choice, setChoice] = useState<DiscoverMediaType | null>(null);
  const available = (["movie", "tv_show"] as const).filter((type) => libraries[type].length > 0);
  // A detected type without a library is left unchosen: swapping it for the
  // other type would send a movie through TV matching.
  const { kind } = release_type;
  const detected = kind === "movies" ? "movie" : kind === "series" ? "tv_show" : null;
  const [only, ...others] = available;
  const preferred = detected ?? (others.length === 0 ? only : null);
  const mediaType = choice ?? available.find((type) => type === preferred) ?? null;
  const category =
    result.category != null
      ? (categories.data?.find((entry) => entry.id === result.category)?.name ??
        String(result.category))
      : null;

  return (
    <Dialog
      id="download-modal"
      className="max-w-lg"
      title={
        <span className="flex items-center gap-2">
          <HeroIcon name="arrow-down-tray" className="h-6 w-6 text-primary" /> {t("Download")}
        </span>
      }
      onClose={onClose}
    >
      <div className="mb-4 min-w-0 rounded-lg bg-base-200 p-4">
        <div className="break-all text-sm font-semibold" title={result.title}>
          {result.title}
        </div>
        <div className="mt-1 flex flex-wrap items-center gap-2 text-sm text-base-content/70">
          <span>{formatSize(result.size)}</span>
          {category !== null && <span className="badge badge-ghost badge-sm">{category}</span>}
        </div>
      </div>
      {libraries.isPending ? (
        <span className="loading loading-spinner" />
      ) : available.length === 0 ? (
        <div role="alert" className="alert alert-warning mb-4">
          <HeroIcon name="exclamation-triangle" className="h-5 w-5" />
          <span className="text-sm">
            {t("No library paths configured.")}{" "}
            <Link to="/admin/library-paths" className="link">
              {t("Configure library paths")}
            </Link>{" "}
            {t("to enable downloads.")}
          </span>
        </div>
      ) : (
        <fieldset className="form-control mb-4">
          <legend className="label">
            <span className="label-text font-semibold">{t.pt("media type", "Type")}</span>
          </legend>
          <div className="join w-full">
            {available.map((type) => (
              <input
                key={type}
                type="radio"
                name="media_type"
                value={type}
                className="btn btn-outline join-item flex-1"
                aria-label={type === "movie" ? t("Movies") : t("TV Series")}
                checked={mediaType === type}
                onChange={() => setChoice(type)}
              />
            ))}
          </div>
          {mediaType === null && (
            <span className="label-text-alt mt-1 text-base-content/60">
              {t("Choose a type to continue.")}
            </span>
          )}
        </fieldset>
      )}
      {mediaType ? (
        <DownloadConfigForm
          // Another type starts from its own defaults.
          key={mediaType}
          mediaType={mediaType}
          onSubmit={(config) => onSubmit(mediaType, config)}
          onClose={onClose}
        />
      ) : (
        <DownloadActions disabled onClose={onClose} />
      )}
    </Dialog>
  );
}

function DownloadConfigForm({
  mediaType,
  onSubmit,
  onClose,
}: {
  mediaType: DiscoverMediaType;
  onSubmit: (config: AddMediaConfig) => void;
  onClose: () => void;
}) {
  // The dialog opens before the release is matched to a title, so a movie's
  // franchise library is not known yet.
  const form = useAddConfig(mediaType, { automaticLibrary: mediaType === "movie" });
  return (
    <form
      id="download-config-form"
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit(form.config);
      }}
    >
      <AddConfigFields form={form} showSearchOnAdd={false} />
      <DownloadActions onClose={onClose} />
    </form>
  );
}

function DownloadActions({
  disabled = false,
  onClose,
}: {
  disabled?: boolean;
  onClose: () => void;
}) {
  const t = useT();
  return (
    <div className="modal-action">
      <button type="button" className="btn btn-ghost" onClick={onClose}>
        {t("Cancel")}
      </button>
      <button type="submit" className="btn btn-primary" disabled={disabled}>
        <HeroIcon name="arrow-down-tray" className="h-5 w-5" /> {t("Download")}
      </button>
    </div>
  );
}

/** `ManualSearchModalComponent`: finds the title by hand when the release names none. */
function ManualMatchDialog({
  release,
  hint,
  selecting,
  onPick,
  onClose,
}: {
  release: Pending;
  hint: string;
  selecting: string | null;
  onPick: (match: MetadataMatch) => void;
  onClose: () => void;
}) {
  const t = useT();
  const [query, setQuery] = useState(hint);
  const [matches, setMatches] = useState<MetadataMatch[]>([]);
  const [searching, setSearching] = useState(false);

  const search = async (event: FormEvent) => {
    event.preventDefault();
    setSearching(true);
    try {
      const { data, error } = await api.GET("/api/v1/metadata/discover", {
        params: { query: { type: release.mediaType, q: query } },
      });
      if (data) {
        setMatches(data.category === "search" ? data.results : []);
      } else {
        flash("error", t("Search failed: %{reason}", { reason: errorText(error, t("Unknown")) }));
      }
    } catch {
      flash("error", t("Search failed unexpectedly"));
    } finally {
      setSearching(false);
    }
  };

  return (
    <Dialog id="manual-search-modal" className="max-w-4xl" title={t("Manual Search Required")}>
      <p className="mb-4 text-sm text-base-content/70">
        {t("Could not automatically parse or find metadata for:")}
        <span className="mt-1 block break-all font-semibold text-base-content">
          {release.result.title}
        </span>
      </p>
      <p className="mb-4 text-sm text-base-content/70">
        {t("Please search manually for the media:")}
      </p>
      <form className="mb-4" onSubmit={(event) => void search(event)}>
        <div className="flex gap-2">
          <input
            type="text"
            name="search_query"
            value={query}
            placeholder={t("Enter media title to search...")}
            className="input input-bordered flex-1"
            onChange={(event) => setQuery(event.target.value)}
          />
          <button type="submit" className="btn btn-primary" disabled={searching || !query.trim()}>
            {searching ? (
              <span className="loading loading-spinner loading-xs" />
            ) : (
              <HeroIcon name="magnifying-glass" className="h-4 w-4" />
            )}{" "}
            {t.pt("search", "Search")}
          </button>
        </div>
      </form>
      {matches.length > 0 && (
        <>
          <div className="divider text-sm">{t("Select a Match")}</div>
          <MatchGrid matches={matches} selecting={selecting} onPick={onPick} showType />
        </>
      )}
      <CancelAction disabled={selecting !== null} onClick={onClose} />
    </Dialog>
  );
}

function MatchGrid({
  matches,
  selecting,
  onPick,
  showType = false,
}: {
  matches: MetadataMatch[];
  selecting: string | null;
  onPick: (match: MetadataMatch) => void;
  showType?: boolean;
}) {
  const t = useT();
  return (
    <div className="grid max-h-[60vh] grid-cols-1 gap-4 overflow-y-auto p-1 md:grid-cols-2">
      {matches.map((match) => {
        const key = matchKey(match);
        const busy = selecting === key;
        const state = busy
          ? "bg-primary/20 ring-2 ring-primary"
          : `bg-base-200 hover:bg-base-300 ${selecting ? "opacity-50" : "cursor-pointer"}`;
        const title = matchTitle(match);
        const year = (match.release_date || match.first_air_date)?.slice(0, 4);
        return (
          <button
            key={key}
            type="button"
            className={`card text-left transition-colors ${state}`}
            disabled={selecting !== null}
            onClick={() => onPick(match)}
          >
            <span className="card-body w-full p-4">
              <span className="flex gap-4">
                {busy || !match.poster_path ? (
                  <span className="flex h-24 w-16 shrink-0 items-center justify-center rounded bg-base-300">
                    {busy ? (
                      <span className="loading loading-spinner loading-md text-primary" />
                    ) : (
                      <HeroIcon name="film" className="h-8 w-8 text-base-content/30" />
                    )}
                  </span>
                ) : (
                  <img
                    src={posterUrl(match.poster_path, "w92")}
                    alt=""
                    className="h-24 w-16 shrink-0 rounded object-cover"
                  />
                )}
                <span className="min-w-0 flex-1">
                  <span className="line-clamp-2 text-base font-semibold">{title}</span>
                  <span className="mt-1 flex items-center gap-2">
                    {year && <span className="text-sm text-base-content/60">{year}</span>}
                    {showType && (
                      <span className="badge badge-outline badge-sm">
                        {match.media_type === "tv_show" ? t("TV Show") : t("Movie")}
                      </span>
                    )}
                    {busy && <span className="badge badge-primary badge-sm">{t("Adding...")}</span>}
                  </span>
                  {match.overview && (
                    <span className="mt-2 line-clamp-3 text-xs text-base-content/50">
                      {match.overview}
                    </span>
                  )}
                </span>
              </span>
            </span>
          </button>
        );
      })}
    </div>
  );
}
