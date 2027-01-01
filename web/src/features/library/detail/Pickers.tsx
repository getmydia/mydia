import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { api } from "../../../api/client";
import type { components } from "../../../api/schema";
import { LANGUAGES, languageName } from "../../../app/languages";
import { flash } from "../../../components/Flash";
import { useT } from "../../../i18n";
import {
  allCollectionsQuery,
  type Collection,
  checkStatus,
  collectionsKey,
  refreshAll,
} from "../../collections/api";
import { HeroIcon } from "../HeroIcon";
import { libraryKey } from "../ListingPage";
import { AVAILABILITY_LEVELS, audioChoiceLabel, availabilityLabel, type Detail } from "./model";
import { PickerModal, PickerOption } from "./PickerModal";

type Patch = components["schemas"]["LibraryItemPatch"];

/** What the pickers offer; editors only, like the endpoint. */
export const itemOptionsQuery = (id: string) => ({
  queryKey: [...libraryKey, "item-options", id] as const,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/library/items/{id}/options", {
      params: { path: { id } },
    });
    if (error || !data) {
      throw new Error("could not load the item's options", { cause: error });
    }
    return data;
  },
});

/** Saves one download setting, with Elixir's flash for each outcome. */
function useSetting(item: Detail, onDone: () => void) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async ({ patch }: { patch: Patch; saved: string; failed: string }) => {
      const { error, response } = await api.PATCH("/api/v1/library/items/{id}", {
        params: { path: { id: item.id } },
        body: patch,
      });
      if (error || !response.ok) {
        throw new Error("could not save the setting", { cause: error });
      }
    },
    onSuccess: (_data, { saved }) => {
      flash("info", saved);
      onDone();
    },
    onError: (_error, { failed }) => {
      flash("error", failed);
      onDone();
    },
    onSettled: () => queryClient.invalidateQueries({ queryKey: [...libraryKey] }),
  });
}

type PickerProps = { item: Detail; onClose: () => void };

/** `PickerModals.quality_profile_modal/1`. */
export function QualityProfileModal({ item, onClose }: PickerProps) {
  const t = useT();
  const options = useQuery(itemOptionsQuery(item.id)).data;
  const save = useSetting(item, onClose);
  const pick = (quality_profile_id: string | null) =>
    save.mutate({
      patch: { quality_profile_id },
      saved: t("Quality profile updated"),
      failed: t("Failed to update quality profile"),
    });
  const fallback = options?.default_quality_profile;
  return (
    <PickerModal id="quality-profile-modal" title={t("Quality Profile")} onClose={onClose}>
      <ul className="menu w-full p-0">
        <PickerOption
          active={!item.quality_profile_id}
          disabled={save.isPending}
          onSelect={() => pick(null)}
        >
          {fallback ? t("Use default (%{name})", { name: fallback }) : t("No profile")}
        </PickerOption>
        {options?.quality_profiles.map((p) => (
          <PickerOption
            key={p.id}
            active={item.quality_profile_id === p.id}
            disabled={save.isPending}
            onSelect={() => pick(p.id)}
          >
            {p.name}
          </PickerOption>
        ))}
      </ul>
    </PickerModal>
  );
}

/** `PickerModals.target_library_modal/1`. */
export function TargetLibraryModal({ item, onClose }: PickerProps) {
  const t = useT();
  const options = useQuery(itemOptionsQuery(item.id)).data;
  const save = useSetting(item, onClose);
  const pick = (library_path_id: string | null) =>
    save.mutate({
      patch: { library_path_id },
      saved: library_path_id
        ? t("Future downloads will go to the selected library")
        : t("Library is now chosen automatically"),
      failed: t("Failed to update the library"),
    });
  return (
    <PickerModal id="target-library-modal" title={t("Download Library")} onClose={onClose}>
      <ul className="menu w-full p-0">
        <PickerOption
          active={!item.library_path_id}
          disabled={save.isPending}
          onSelect={() => pick(null)}
        >
          {t("Automatic")}
        </PickerOption>
        {options?.libraries.map((l) => (
          <PickerOption
            key={l.id}
            active={item.library_path_id === l.id}
            disabled={save.isPending}
            onSelect={() => pick(l.id)}
          >
            {l.name}
          </PickerOption>
        ))}
      </ul>
      <p className="mt-3 text-xs text-base-content/60">
        {t(
          "Changing this affects future downloads. Files already on disk stay where they are. Use Move to library to move them.",
        )}
      </p>
    </PickerModal>
  );
}

/** `AvailabilityComponents.availability_modal/1`. */
export function AvailabilityModal({ item, onClose }: PickerProps) {
  const t = useT();
  const options = useQuery(itemOptionsQuery(item.id)).data;
  const save = useSetting(item, onClose);
  const pick = (minimum_availability: string | null) =>
    save.mutate({
      patch: { minimum_availability },
      saved: minimum_availability
        ? t("Search start updated")
        : t("Search start now follows the server default"),
      failed: t("Could not save when search starts"),
    });
  return (
    <PickerModal id="availability-modal" title={t("Search Starts")} onClose={onClose}>
      <p className="mb-3 text-sm text-base-content/60">
        {t("Automatic search waits until this point. The Search button on this page ignores it.")}
      </p>
      <ul className="menu w-full p-0">
        <PickerOption
          id="availability-option-default"
          active={!item.minimum_availability}
          disabled={save.isPending}
          onSelect={() => pick(null)}
        >
          {t("Server default (%{level})", {
            level: options ? availabilityLabel(t, options.default_minimum_availability) : "…",
          })}
        </PickerOption>
        {AVAILABILITY_LEVELS.map((level) => (
          <PickerOption
            key={level}
            id={`availability-option-${level}`}
            active={item.minimum_availability === level}
            disabled={save.isPending}
            onSelect={() => pick(level)}
          >
            {availabilityLabel(t, level)}
          </PickerOption>
        ))}
      </ul>
    </PickerModal>
  );
}

/** `DownloadAudioComponents.download_audio_modal/1`. */
export function DownloadAudioModal({ item, onClose }: PickerProps) {
  const t = useT();
  const save = useSetting(item, onClose);
  const current = item.download_audio_language ?? null;
  const original = item.original_language ?? null;
  const originalActive = current === "original" || (original !== null && current === original);
  const pick = (download_audio_language: string | null) =>
    save.mutate({
      patch: { download_audio_language },
      saved: download_audio_language
        ? t("Download audio updated")
        : t("Download audio now follows the server default"),
      failed: t("Could not save the download audio"),
    });
  // Every offered language but the title's own, which the Original row covers,
  // plus a stored choice outside the list so it still shows as active.
  const languages = LANGUAGES.filter(([code]) => code !== original);
  if (
    current &&
    current !== "original" &&
    current !== original &&
    !LANGUAGES.some(([code]) => code === current)
  ) {
    languages.push([current, languageName(current)]);
  }
  return (
    <PickerModal id="download-audio-modal" title={t("Download Audio")} onClose={onClose}>
      <p className="mb-3 text-sm text-base-content/60">
        {t(
          "Search prefers releases with this audio. A language other than the original falls back to the original.",
        )}
      </p>
      <ul className="menu w-full p-0">
        <PickerOption
          id="download-audio-option-default"
          active={current === null}
          disabled={save.isPending}
          onSelect={() => pick(null)}
        >
          {t("Server default (%{language})", {
            language: audioChoiceLabel(t, item.default_download_audio_language, null),
          })}
        </PickerOption>
        <PickerOption
          id="download-audio-option-original"
          active={originalActive}
          disabled={save.isPending}
          onSelect={() => pick("original")}
        >
          {original
            ? t("Original language (%{language})", { language: languageName(original) })
            : t("Original language")}
        </PickerOption>
      </ul>
      {!original && (
        <p className="mt-1 px-3 text-xs text-base-content/60">
          {t(
            "This show's original language is unknown, so Original prefers nothing until its metadata names one.",
          )}
        </p>
      )}
      <div className="divider my-1" />
      <ul className="menu max-h-64 w-full flex-nowrap overflow-y-auto p-0">
        {languages.map(([code, name]) => (
          <PickerOption
            key={code}
            id={`download-audio-option-${code}`}
            active={current === code && !originalActive}
            disabled={save.isPending}
            onSelect={() => pick(code)}
          >
            {name}
          </PickerOption>
        ))}
      </ul>
    </PickerModal>
  );
}

/** The caller's collections that hold the item. */
export const itemCollectionsQuery = (id: string) => ({
  queryKey: [...collectionsKey, "for-item", id] as const,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/collections/for-item/{media_item_id}", {
      params: { path: { media_item_id: id } },
    });
    if (error || !data) {
      throw new Error("could not load the item's collections", { cause: error });
    }
    return data;
  },
});

/** The Favorite button's state and toggle (`toggle_favorite`). */
export function useFavorite(itemId: string) {
  const t = useT();
  const queryClient = useQueryClient();
  const collections = useQuery(itemCollectionsQuery(itemId)).data;
  const toggle = useMutation({
    mutationFn: async () => {
      const { data, error } = await api.POST(
        "/api/v1/collections/favorites/{media_item_id}/toggle",
        { params: { path: { media_item_id: itemId } } },
      );
      if (error || !data) {
        throw new Error("could not toggle the favorite", { cause: error });
      }
      return data.favorite;
    },
    onSuccess: (favorite) =>
      flash("info", favorite ? t("Added to Favorites") : t("Removed from Favorites")),
    onError: () => flash("error", t("Failed to update favorites")),
    onSettled: () => refreshAll(queryClient),
  });
  return { on: collections?.some((c) => c.is_system && c.owned) ?? false, toggle };
}

/** `PickerModals.add_to_collection_modal/1`. */
export function AddToCollectionModal({ item, onClose }: PickerProps) {
  const t = useT();
  const queryClient = useQueryClient();
  const all = useQuery(allCollectionsQuery);
  const holding = useQuery(itemCollectionsQuery(item.id)).data ?? [];
  const targets = (all.data ?? []).filter((c) => c.owned && c.type === "manual");
  const change = useMutation({
    mutationFn: async ({ collection, held }: { collection: Collection; held: boolean }) => {
      const { error, response } = held
        ? await api.DELETE("/api/v1/collections/{id}/items/{media_item_id}", {
            params: { path: { id: collection.id, media_item_id: item.id } },
          })
        : await api.POST("/api/v1/collections/{id}/items", {
            params: { path: { id: collection.id } },
            body: { media_item_ids: [item.id] },
          });
      checkStatus(response, error);
    },
    onSuccess: (_data, { collection, held }) =>
      flash(
        "info",
        held
          ? t("Removed from %{name}", { name: collection.name })
          : t("Added to %{name}", { name: collection.name }),
      ),
    onError: (_error, { held }) =>
      flash(
        "error",
        held ? t("Failed to remove from collection") : t("Failed to add to collection"),
      ),
    onSettled: () => refreshAll(queryClient),
  });
  return (
    <PickerModal
      id="add-to-collection-modal"
      title={t("Add to Collection")}
      closeLabel={t("Close")}
      onClose={onClose}
    >
      {all.isPending ? (
        <span className="loading loading-spinner loading-sm" role="status" />
      ) : targets.length === 0 ? (
        <>
          <p className="mb-3 text-sm text-base-content/60">{t("No collections yet.")}</p>
          <Link to="/collections" className="btn btn-primary btn-sm">
            <HeroIcon name="plus" className="h-4 w-4" /> {t("Create Collection")}
          </Link>
        </>
      ) : (
        <>
          <ul className="menu w-full p-0">
            {targets.map((c) => {
              const held = holding.some((h) => h.id === c.id);
              return (
                <li key={c.id}>
                  <button
                    type="button"
                    className="justify-between"
                    aria-pressed={held}
                    disabled={change.isPending}
                    onClick={() => change.mutate({ collection: c, held })}
                  >
                    <span className="flex items-center gap-2">
                      <HeroIcon name={c.is_system ? "star" : "folder"} className="h-4 w-4" />
                      {c.name}
                    </span>
                    {held && <HeroIcon name="check" className="h-4 w-4 text-success" />}
                  </button>
                </li>
              );
            })}
          </ul>
          <Link to="/collections" className="btn btn-ghost btn-sm mt-2">
            <HeroIcon name="folder-open" className="h-4 w-4" /> {t("Manage Collections")}
          </Link>
        </>
      )}
    </PickerModal>
  );
}
