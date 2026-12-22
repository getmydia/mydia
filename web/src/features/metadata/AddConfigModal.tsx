import { posterUrl } from "../../app/media";
import { useT } from "../../i18n";
import { HeroIcon } from "../collections/heroIcons";
import { AddConfigFields, useAddConfig } from "./AddConfigFields";
import type { Item } from "./DiscoverParts";
import type { AddMediaConfig, DiscoverMediaType } from "./libraryApi";

/**
 * `AddMediaComponents.add_config_modal/1`: the "Configure Before Adding"
 * dialog with the library, quality profile, monitoring, season monitoring and
 * search-on-add controls.
 */
export function AddConfigModal({
  item,
  mediaType,
  onSubmit,
  onClose,
}: {
  item: Item;
  mediaType: DiscoverMediaType;
  onSubmit: (config: AddMediaConfig) => void;
  onClose: () => void;
}) {
  const t = useT();
  const form = useAddConfig(mediaType);

  const title = item.title ?? item.name ?? item.original_title ?? item.original_name ?? "";
  const overview = item.overview;

  return (
    <div
      id="add-config-modal"
      className="modal modal-open z-[1000]"
      role="dialog"
      aria-modal="true"
      aria-labelledby="add-config-modal-title"
    >
      <div id="add-config-modal-box" className="modal-box max-h-[90dvh] max-w-2xl overflow-y-auto">
        <h3 id="add-config-modal-title" className="mb-4 text-lg font-bold">
          {t("Configure Before Adding")}
        </h3>

        <div className="mb-6 flex gap-4 rounded-lg bg-base-300 p-4">
          <div className="w-20 flex-shrink-0">
            <img src={posterUrl(item.poster_path, "w185")} alt={title} className="w-full rounded" />
          </div>
          <div className="min-w-0 flex-1">
            <h4 className="text-base font-bold">{title}</h4>
            <p className="text-sm text-base-content/70">
              {item.year != null ? String(item.year) : t("N/A")}
            </p>
            {overview && (
              <p
                id="add-config-preview-overview"
                className="mt-2 line-clamp-3 text-xs text-base-content/60 max-sm:hidden"
              >
                {overview}
              </p>
            )}
          </div>
        </div>

        <form
          id="add-config-form"
          onSubmit={(e) => {
            e.preventDefault();
            onSubmit(form.config);
          }}
        >
          <AddConfigFields form={form} />

          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("Cancel")}
            </button>
            <button
              type="submit"
              className="btn btn-primary"
              disabled={form.libraries.length === 0}
            >
              <HeroIcon name="plus" className="h-5 w-5" /> {t("Add to Library")}
            </button>
          </div>
        </form>
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop" onClick={onClose} />
    </div>
  );
}
