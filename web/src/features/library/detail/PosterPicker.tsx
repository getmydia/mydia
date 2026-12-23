import { useMutation, useQuery } from "@tanstack/react-query";
import { type ReactNode, useEffect, useState } from "react";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { posterUrl } from "../../../app/media";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import { HeroIcon } from "../HeroIcon";
import { libraryKey } from "../ListingPage";
import type { Detail, T } from "./model";
import { answer, errorCode, useRefreshLibrary } from "./request";

type Tab = "browse" | "upload" | "folder";
type ProviderPoster = components["schemas"]["MetadataProviderPoster"];
type FolderImage = components["schemas"]["LibraryPosterCandidate"];

const MAX_BYTES = 10_000_000;
const ACCEPTED = /\.(jpe?g|png|webp)$/i;

/** `PosterPicker.Tabs.error_message/1`. */
function saveError(t: T, code: string | undefined): string {
  switch (code) {
    case "unsupported_format":
      return t("That file is not a JPEG, PNG or WebP image.");
    case "too_large":
      return t("That image is larger than 10 MB.");
    case "file_not_found":
      return t("That file is no longer in the item's folder.");
    case "invalid_poster":
      return t("That poster cannot be used.");
    case "forbidden":
      return t("You do not have permission to change this poster.");
    default:
      return t("The poster could not be saved.");
  }
}

function uploadError(t: T, file: File): string | null {
  if (!ACCEPTED.test(file.name)) {
    return saveError(t, "unsupported_format");
  }
  return file.size > MAX_BYTES ? saveError(t, "too_large") : null;
}

const spinner = (
  <div className="flex justify-center py-12">
    <span className="loading loading-spinner loading-lg" role="status" />
  </div>
);

const GRID = "grid grid-cols-3 gap-3 sm:grid-cols-4 md:grid-cols-5";

/** One image to choose. */
function Choice({
  id,
  src,
  label,
  selected,
  className,
  onSelect,
  children,
}: {
  id: string;
  src: string;
  label: string;
  selected: boolean;
  className: string;
  onSelect: () => void;
  children: ReactNode;
}) {
  return (
    <button
      id={id}
      type="button"
      aria-pressed={selected}
      aria-label={label}
      className={`overflow-hidden rounded-box border-2 transition-colors ${className} ${
        selected ? "border-primary" : "border-transparent hover:border-base-content/30"
      }`}
      onClick={onSelect}
    >
      <img
        src={src}
        alt=""
        loading="lazy"
        className="aspect-[2/3] w-full bg-base-300 object-cover"
      />
      {children}
    </button>
  );
}

function BrowseTab({
  posters,
  current,
  selected,
  onSelect,
}: {
  posters: ProviderPoster[];
  current: string | null | undefined;
  selected: string | null;
  onSelect: (path: string) => void;
}) {
  const t = useT();
  if (posters.length === 0) {
    return (
      <p className="py-8 text-center text-sm opacity-70">
        {t("The metadata provider has no posters for this title.")}
      </p>
    );
  }
  return (
    <div className={GRID}>
      {posters.map(({ path, source, language }, index) => (
        <Choice
          key={path}
          id={`poster-option-${index}`}
          src={posterUrl(path, "w185")}
          label={[source.toUpperCase(), language, index + 1].filter(Boolean).join(" ")}
          selected={selected === path}
          className="relative"
          onSelect={() => onSelect(path)}
        >
          <span className="absolute bottom-1 left-1 flex gap-1">
            <span className="badge badge-neutral badge-xs">{source.toUpperCase()}</span>
            {language && <span className="badge badge-neutral badge-xs">{language}</span>}
          </span>
          {path === current && (
            <span className="badge badge-primary badge-xs absolute top-1 right-1">
              {t("Current")}
            </span>
          )}
        </Choice>
      ))}
    </div>
  );
}

function UploadTab({ file, onChange }: { file: File | null; onChange: (f: File | null) => void }) {
  const t = useT();
  const [preview, setPreview] = useState<string | null>(null);
  // A new input after each removal, so that the same file can be chosen again.
  const [removals, setRemovals] = useState(0);
  useEffect(() => {
    if (!file) {
      setPreview(null);
      return;
    }
    const url = URL.createObjectURL(file);
    setPreview(url);
    return () => URL.revokeObjectURL(url);
  }, [file]);
  const error = file && uploadError(t, file);
  return (
    <form
      id="poster-upload-form"
      className="flex flex-col gap-4"
      onSubmit={(e) => e.preventDefault()}
    >
      <label className="flex flex-col gap-2">
        <span className="text-sm opacity-75">{t("JPEG, PNG or WebP, up to 10 MB.")}</span>
        <input
          key={removals}
          type="file"
          accept=".jpg,.jpeg,.png,.webp"
          className="file-input w-full"
          onChange={(e) => onChange(e.target.files?.[0] ?? null)}
        />
      </label>
      {file && (
        <div className="flex items-start gap-4">
          {preview && (
            <img src={preview} alt="" className="aspect-[2/3] w-32 rounded-box object-cover" />
          )}
          <div className="min-w-0 flex-1">
            <p className="truncate text-sm">{file.name}</p>
            {error && <p className="text-sm text-error">{error}</p>}
            <button
              type="button"
              className="btn btn-ghost btn-xs mt-2"
              onClick={() => {
                setRemovals((n) => n + 1);
                onChange(null);
              }}
            >
              {t("Remove")}
            </button>
          </div>
        </div>
      )}
    </form>
  );
}

const sameImage = (a: FolderImage, b: FolderImage | null) =>
  a.library_path_id === b?.library_path_id && a.relative_path === b.relative_path;

function FolderTab({
  itemId,
  images,
  selected,
  onSelect,
}: {
  itemId: string;
  images: FolderImage[];
  selected: FolderImage | null;
  onSelect: (image: FolderImage) => void;
}) {
  const t = useT();
  if (images.length === 0) {
    return (
      <p className="py-8 text-center text-sm opacity-70">
        {t("No JPEG, PNG or WebP files sit next to this item's files.")}
      </p>
    );
  }
  return (
    <div className={GRID}>
      {images.map((image, index) => {
        const path = image.relative_path.split("/").map(encodeURIComponent).join("/");
        return (
          <Choice
            key={`${image.library_path_id}/${image.relative_path}`}
            id={`poster-candidate-${index}`}
            src={`/media/${itemId}/poster-candidates/${image.library_path_id}/${path}`}
            label={image.name}
            selected={sameImage(image, selected)}
            className="flex flex-col text-left"
            onSelect={() => onSelect(image)}
          >
            <span className="truncate px-1 py-0.5 text-xs">{image.name}</span>
          </Choice>
        );
      })}
    </div>
  );
}

/**
 * `MediaLive.Show.PosterPicker`: a poster of the provider's, an uploaded image or an image file
 * beside the item's own, or back to the provider's default.
 */
export function PosterPicker({ item, onClose }: { item: Detail; onClose: () => void }) {
  const t = useT();
  const refresh = useRefreshLibrary();
  const [tab, setTab] = useState<Tab>("browse");
  const [poster, setPoster] = useState<string | null>(null);
  const [upload, setUpload] = useState<File | null>(null);
  const [image, setImage] = useState<FolderImage | null>(null);
  const params = { path: { id: item.id } };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const posters = useQuery({
    queryKey: [...libraryKey, "provider-posters", item.id],
    retry: false,
    queryFn: async () =>
      (await answer(api.GET("/api/v1/metadata/items/{id}/posters", { params }))).posters,
  });
  const images = useQuery({
    queryKey: [...libraryKey, "folder-posters", item.id],
    retry: false,
    queryFn: async () =>
      (await answer(api.GET("/api/v1/library/items/{id}/poster-candidates", { params }))).files,
  });

  const save = useMutation({
    mutationFn: async (reset: boolean) => {
      if (reset) {
        await answer(api.DELETE("/api/v1/library/items/{id}/poster", { params }));
      } else if (tab === "browse" && poster) {
        await answer(
          api.PUT("/api/v1/library/items/{id}/poster", { params, body: { path: poster } }),
        );
      } else if (tab === "folder" && image) {
        const { library_path_id, relative_path } = image;
        await answer(
          api.PUT("/api/v1/library/items/{id}/poster", {
            params,
            body: { library_path_id, relative_path },
          }),
        );
      } else if (tab === "upload" && upload) {
        await answer(
          api.PUT("/api/v1/library/items/{id}/poster/upload", {
            params,
            // The schema types a binary body as a string; the serializer sends the file itself.
            body: upload as unknown as string,
            bodySerializer: (body) => body,
            headers: { "Content-Type": "application/octet-stream" },
          }),
        );
      }
    },
    onSuccess: () => {
      flash("info", t("Poster updated"));
      refresh();
      onClose();
    },
  });

  const canSave = {
    browse: poster !== null,
    upload: upload !== null && uploadError(t, upload) === null,
    folder: image !== null,
  }[tab];
  const tabs: [Tab, string][] = [
    ["browse", t("Browse")],
    ["upload", t("Upload")],
    ["folder", t("From folder")],
  ];

  return (
    <div
      id="poster-picker"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="poster-picker-title"
    >
      <div className="modal-box max-w-3xl">
        <h3 id="poster-picker-title" className="mb-3 text-lg font-bold">
          {t("Change poster")}
        </h3>

        <div role="tablist" className="tabs tabs-box mb-4">
          {tabs.map(([key, label]) => (
            <button
              key={key}
              id={`poster-tab-${key}`}
              type="button"
              role="tab"
              aria-selected={tab === key}
              className={`tab ${tab === key ? "tab-active" : ""}`}
              onClick={() => {
                setTab(key);
                save.reset();
              }}
            >
              {label}
            </button>
          ))}
        </div>

        <div className="max-h-[60vh] min-h-48 overflow-y-auto">
          {tab === "browse" &&
            (posters.isFetching && !posters.data ? (
              spinner
            ) : posters.data ? (
              <BrowseTab
                posters={posters.data}
                current={item.poster_path}
                selected={poster}
                onSelect={setPoster}
              />
            ) : (
              <div id="poster-browse-error" className="alert alert-error" role="alert">
                <HeroIcon name="exclamation-triangle" className="h-5 w-5" />
                <span>{t("Could not load posters from the metadata provider.")}</span>
                <button type="button" className="btn btn-sm" onClick={() => void posters.refetch()}>
                  {t("Retry")}
                </button>
              </div>
            ))}
          {tab === "upload" && (
            <UploadTab
              file={upload}
              onChange={(file) => {
                setUpload(file);
                save.reset();
              }}
            />
          )}
          {tab === "folder" &&
            (images.isPending ? (
              spinner
            ) : (
              <FolderTab
                itemId={item.id}
                images={images.data ?? []}
                selected={image}
                onSelect={setImage}
              />
            ))}
        </div>

        {save.isError && (
          <div id="poster-save-error" className="alert alert-error mt-4" role="alert">
            <HeroIcon name="exclamation-triangle" className="h-5 w-5" />
            <span>{saveError(t, errorCode(save.error))}</span>
          </div>
        )}

        <div className="modal-action">
          {item.poster_override && (
            <button
              id="poster-reset"
              type="button"
              className="btn btn-ghost mr-auto"
              disabled={save.isPending}
              onClick={() => save.mutate(true)}
            >
              {t("Reset to default")}
            </button>
          )}
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            id="poster-save"
            type="button"
            className="btn btn-primary"
            disabled={!canSave || save.isPending}
            onClick={() => save.mutate(false)}
          >
            {t("Save")}
          </button>
        </div>
      </div>
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      <div id="poster-picker-backdrop" className="modal-backdrop" onClick={onClose} />
    </div>
  );
}
