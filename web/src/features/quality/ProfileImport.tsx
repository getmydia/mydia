import { useMutation, useQuery } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { useT } from "../../i18n";
import { ApiFailure, Modal } from "../accounts/adminUi";
import { SegmentedControl } from "../downloads/Segmented";
import { AdminList, AdminRow, RowAction, RowActions } from "../indexers/adminChrome";
import { HeroIcon } from "../indexers/heroicon";
import {
  importProfileUrl,
  importQualityPreset,
  type QualityPreset,
  qualityPresetsQuery,
} from "./api";

type Category = "all" | QualityPreset["category"];

/** `ModalComponents.import_modal/1`: a profile from a JSON or YAML address. */
export function ImportProfileModal({
  onClose,
  onImported,
}: {
  onClose: () => void;
  onImported: () => void;
}) {
  const t = useT();
  const [url, setUrl] = useState("");
  const importUrl = useMutation({
    mutationFn: () => importProfileUrl(url.trim()),
    onSuccess: onImported,
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    importUrl.mutate();
  };
  return (
    <Modal
      id="import-quality-profile-modal"
      icon="hero-arrow-up-tray"
      title={t("Import Quality Profile")}
      subtitle={t("From a JSON or YAML URL")}
      onClose={onClose}
    >
      <form id="import-profile-form" onSubmit={submit}>
        <label htmlFor="import-profile-url" className="mb-1 block text-sm font-semibold">
          {t("Profile URL")}
        </label>
        <input
          id="import-profile-url"
          type="url"
          required
          placeholder="https://example.com/my-quality-profile.json"
          className="input input-bordered w-full"
          value={url}
          onChange={(e) => setUrl(e.target.value)}
        />
        <p className="mt-1 text-xs text-base-content/70">
          {t("Enter the URL of a JSON or YAML quality profile")}
        </p>
        {importUrl.isError && (
          <div role="alert" className="alert alert-error mt-4">
            <HeroIcon name="hero-exclamation-circle" className="w-5 h-5" />
            <span className="text-sm">
              {importUrl.error instanceof ApiFailure && importUrl.error.message
                ? importUrl.error.message
                : t("An error occurred")}
            </span>
          </div>
        )}
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={importUrl.isPending}>
            <HeroIcon name="hero-arrow-down-tray" className="w-4 h-4" /> {t.pt("import", "Import")}
          </button>
        </div>
      </form>
    </Modal>
  );
}

/** `PresetsComponents.browse_presets_modal/1`: the bundled community profiles. */
export function PresetsModal({
  onClose,
  onImported,
}: {
  onClose: () => void;
  onImported: (name: string) => void;
}) {
  const t = useT();
  const presets = useQuery(qualityPresetsQuery);
  const [category, setCategory] = useState<Category>("all");
  const importPreset = useMutation({
    mutationFn: (preset: QualityPreset) => importQualityPreset(preset.id),
    onSuccess: (_, preset) => onImported(preset.name),
  });
  const shown = (presets.data ?? []).filter((p) => category === "all" || p.category === category);
  const failure = importPreset.error ?? presets.error;

  const line = (label: string, values: string[] | null | undefined) =>
    values && values.length > 0 ? (
      <div className="flex gap-2 text-xs">
        <span className="min-w-[4rem] font-medium">{label}</span>
        <span className="opacity-70">{values.join(", ")}</span>
      </div>
    ) : null;

  return (
    <Modal
      id="quality-profile-presets-modal"
      size="lg"
      icon="hero-sparkles"
      title={t("Browse Quality Profile Presets")}
      subtitle={t("Start from a community-tested profile")}
      onClose={onClose}
    >
      {failure && (
        <div role="alert" className="alert alert-error mb-4">
          <span>
            {importPreset.error
              ? t("Failed to import preset: %{errors}", { errors: importPreset.error.message })
              : t("An error occurred")}
          </span>
        </div>
      )}
      <div className="mb-4 overflow-x-auto">
        <SegmentedControl<Category>
          id="quality-profile-presets-filter"
          label={t("Filter presets by source")}
          value={category}
          onSelect={setCategory}
          options={[
            { value: "all", label: t("All") },
            { value: "trash_guides", label: "TRaSH Guides" },
            { value: "profilarr", label: "Profilarr" },
            { value: "storage_optimized", label: t("Storage Optimized") },
            { value: "use_case", label: t("Use Cases") },
          ]}
        />
      </div>
      {presets.isPending ? (
        <div className="flex justify-center py-8">
          <span className="loading loading-spinner" />
        </div>
      ) : (
        <AdminList
          id="quality-profile-presets"
          items={shown}
          empty={t("No presets found for this category.")}
          row={(preset) => {
            const standards = preset.profile_data.quality_standards;
            return (
              <AdminRow
                key={preset.id}
                id={`preset-${preset.id}`}
                title={preset.name}
                descriptor={preset.description}
                details={
                  <>
                    <div className="flex flex-wrap gap-1">
                      {preset.tags.slice(0, 5).map((tag) => (
                        <span key={tag} className="badge badge-sm badge-ghost">
                          {tag}
                        </span>
                      ))}
                      {preset.tags.length > 5 && (
                        <span className="badge badge-sm badge-ghost opacity-50">
                          +{preset.tags.length - 5}
                        </span>
                      )}
                    </div>
                    <div className="flex items-center gap-3 text-xs opacity-60">
                      <span className="flex items-center gap-1">
                        <HeroIcon name="hero-information-circle" className="w-3 h-3" />
                        {preset.source}
                      </span>
                      {preset.source_url && (
                        <a
                          href={preset.source_url}
                          target="_blank"
                          rel="noopener noreferrer"
                          className="link link-hover flex items-center gap-1"
                        >
                          <HeroIcon name="hero-arrow-top-right-on-square" className="w-3 h-3" />{" "}
                          {t("Docs")}
                        </a>
                      )}
                    </div>
                    {line(t("Resolution:"), standards.preferred_resolutions)}
                    {line(t("Codecs:"), standards.preferred_video_codecs)}
                    {line(t("Sources:"), standards.preferred_sources)}
                  </>
                }
                actions={
                  <RowActions>
                    <RowAction
                      id={`import-preset-${preset.id}`}
                      icon="hero-arrow-down-tray"
                      title={t("Import preset")}
                      loading={importPreset.isPending && importPreset.variables?.id === preset.id}
                      onClick={() => importPreset.mutate(preset)}
                    />
                  </RowActions>
                }
              />
            );
          }}
        />
      )}
      <div className="modal-action">
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Close")}
        </button>
      </div>
    </Modal>
  );
}
