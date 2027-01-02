import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { showFlash } from "../../components/Flash";
import { useT } from "../../i18n";
import { ApiFailure, errorText, Modal } from "../accounts/adminUi";
import { AppLink } from "../accounts/kit";
import { AdminList, AdminPage, AdminRow, RowAction, RowActions } from "../indexers/adminChrome";
import { HeroIcon } from "../indexers/heroicon";
import { HeroIcon as ChevronIcon } from "../library/HeroIcon";
import {
  createQualityProfile,
  customFormatsQuery,
  deleteQualityProfile,
  type QualityProfile,
  qualityProfilesKey,
  qualityProfilesQuery,
  setDefaultQualityProfile,
  setProfileScores,
} from "./api";
import { ImportProfileModal, PresetsModal } from "./ProfileImport";
import { QualityProfileModal } from "./QualityProfileModal";

function yamlScalar(value: unknown): string {
  if (value === null || value === undefined) {
    return "null";
  }
  if (typeof value === "number" || typeof value === "boolean") {
    return String(value);
  }
  const text = String(value);
  return /^[A-Za-z0-9_][A-Za-z0-9_./+-]*$/.test(text) &&
    !/^(true|false|null|yes|no|~)$/i.test(text) &&
    !/^[-+]?[0-9.]+$/.test(text)
    ? text
    : JSON.stringify(text);
}

function toYaml(value: unknown, indent = 0): string {
  const pad = "  ".repeat(indent);
  if (Array.isArray(value)) {
    if (value.length === 0) {
      return `${pad}[]\n`;
    }
    return value
      .map((item) =>
        item !== null && typeof item === "object"
          ? `${pad}-\n${toYaml(item, indent + 1)}`
          : `${pad}- ${yamlScalar(item)}\n`,
      )
      .join("");
  }
  if (value !== null && typeof value === "object") {
    const entries = Object.entries(value as Record<string, unknown>);
    if (entries.length === 0) {
      return `${pad}{}\n`;
    }
    return entries
      .map(([key, item]) =>
        item !== null &&
        typeof item === "object" &&
        (Array.isArray(item) ? item.length > 0 : Object.keys(item).length > 0)
          ? `${pad}${key}:\n${toYaml(item, indent + 1)}`
          : `${pad}${key}: ${item !== null && typeof item === "object" ? (Array.isArray(item) ? "[]" : "{}") : yamlScalar(item)}\n`,
      )
      .join("");
  }
  return `${pad}${yamlScalar(value)}\n`;
}

function exportProfile(profile: QualityProfile, format: "json" | "yaml") {
  const data = {
    schema_version: 1,
    name: profile.name,
    description: profile.description,
    upgrades_allowed: profile.upgrades_allowed,
    upgrade_until_score: profile.upgrade_until_score,
    min_upgrade_margin: profile.min_upgrade_margin,
    grab_delay_hours: profile.grab_delay_hours,
    quality_standards: profile.quality_standards,
    version: profile.version,
    exported_at: new Date().toISOString(),
  };
  const body = format === "json" ? `${JSON.stringify(data, null, 2)}\n` : toYaml(data);
  const mime = format === "json" ? "application/json" : "application/x-yaml";
  const url = URL.createObjectURL(new Blob([body], { type: mime }));
  const link = document.createElement("a");
  link.href = url;
  link.download = `${profile.name}.${format}`;
  document.body.appendChild(link);
  link.click();
  link.remove();
  URL.revokeObjectURL(url);
}

export function QualityProfilesPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const profiles = useQuery(qualityProfilesQuery);
  const formats = useQuery(customFormatsQuery);
  const [editing, setEditing] = useState<QualityProfile | "new" | null>(null);
  const [importing, setImporting] = useState<"preset" | "url" | null>(null);
  const [deleting, setDeleting] = useState<QualityProfile | null>(null);
  const [forceDelete, setForceDelete] = useState(false);
  const [affected, setAffected] = useState<string | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Quality Profiles")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: qualityProfilesKey });

  const defaultMutation = useMutation({
    mutationFn: (profileId: string | null) => setDefaultQualityProfile(profileId),
    onSuccess: () => {
      showFlash({ kind: "info", text: t("Default quality profile updated") });
      void refresh();
    },
    onError: () =>
      showFlash({ kind: "error", text: t("Failed to update default quality profile") }),
  });

  const duplicateMutation = useMutation({
    mutationFn: async (profile: QualityProfile) => {
      const cloned = await createQualityProfile({
        name: `${profile.name} (Copy)`,
        description: profile.description,
        upgrades_allowed: profile.upgrades_allowed,
        upgrade_until_score: profile.upgrade_until_score,
        min_upgrade_margin: profile.min_upgrade_margin,
        grab_delay_hours: profile.grab_delay_hours,
        quality_standards: profile.quality_standards ?? { preferred_resolutions: ["1080p"] },
      });
      if (profile.custom_format_scores.length > 0) {
        await setProfileScores(cloned.id, profile.custom_format_scores);
      }
      return cloned;
    },
    onSuccess: () => {
      showFlash({ kind: "info", text: t("Quality profile cloned successfully") });
      void refresh();
    },
    onError: (e) => {
      const msg = errorText(e, t("An error occurred"));
      showFlash({ kind: "error", text: msg });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: ({ id, force }: { id: string; force: boolean }) => deleteQualityProfile(id, force),
    onSuccess: (_, vars) => {
      showFlash({
        kind: "info",
        text: vars.force
          ? t("Quality profile deleted and unassigned from media items")
          : t("Quality profile deleted successfully"),
      });
      setDeleting(null);
      setForceDelete(false);
      void refresh();
    },
    onError: (e, vars) => {
      if (!vars.force && e instanceof ApiFailure && e.message.toLowerCase().includes("in use")) {
        setForceDelete(true);
        setAffected(/\d+/.exec(e.message)?.[0] ?? null);
        return;
      }
      const msg = errorText(e, t("An error occurred"));
      showFlash({ kind: "error", text: msg });
      setDeleting(null);
      setForceDelete(false);
    },
  });

  const defaultProfile = profiles.data?.find((p) => p.is_default);

  return (
    <AdminPage
      page="quality"
      count={profiles.data?.length ?? 0}
      actions={
        <>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            onClick={() => setImporting("preset")}
          >
            <HeroIcon name="hero-sparkles" className="w-4 h-4" />
            <span className="hidden sm:inline">{t("Browse Presets")}</span>
            <span className="sm:hidden">{t("Presets")}</span>
          </button>
          <button
            type="button"
            className="btn btn-sm btn-ghost"
            onClick={() => setImporting("url")}
          >
            <HeroIcon name="hero-arrow-up-tray" className="w-4 h-4" /> {t.pt("import", "Import")}
          </button>
          <button
            id="quality-profile-new"
            type="button"
            className="btn btn-sm btn-primary"
            onClick={() => setEditing("new")}
          >
            <HeroIcon name="hero-plus" className="w-4 h-4" /> {t("New")}
          </button>
        </>
      }
    >
      <div className="space-y-4" id="quality-profiles-section">
        <AppLink to="/admin/quality" className="btn btn-ghost btn-sm -ml-2">
          <ChevronIcon name="chevron-left" className="w-4 h-4" /> {t("Back to Quality")}
        </AppLink>
        <div className="bg-base-200 rounded-box p-4">
          <div className="flex flex-col sm:flex-row sm:items-center gap-3">
            <div className="flex-1">
              <div className="font-medium">{t("Default Quality Profile")}</div>
              <div className="text-xs opacity-60">
                {t("Used when adding new media items to your library")}
              </div>
            </div>
            <form id="default-quality-profile-form" onSubmit={(e) => e.preventDefault()}>
              <select
                id="default-quality-profile-select"
                name="profile_id"
                className="select select-sm select-bordered w-full sm:w-64"
                value={defaultProfile?.id ?? ""}
                disabled={defaultMutation.isPending}
                onChange={(e) => defaultMutation.mutate(e.target.value || null)}
              >
                <option value="">{t("None (no default)")}</option>
                {profiles.data?.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </select>
            </form>
          </div>
        </div>

        {profiles.isError && (
          <div role="alert" className="alert alert-error">
            <span>{t("An error occurred")}</span>
          </div>
        )}

        {profiles.data && (
          <AdminList
            id="quality-profiles"
            items={profiles.data}
            empty={t("No quality profiles configured yet. Create one to get started.")}
            row={(profile) => {
              const standards = profile.quality_standards ?? {};
              const codecs = standards.preferred_video_codecs ?? [];
              const resolutions = standards.preferred_resolutions ?? [];
              const movieMin = standards.movie_min_size_mb;
              const movieMax = standards.movie_max_size_mb;
              const episodeMin = standards.episode_min_size_mb;
              const episodeMax = standards.episode_max_size_mb;
              return (
                <AdminRow
                  key={profile.id}
                  id={`quality-profile-${profile.id}`}
                  title={
                    <>
                      {profile.name}
                      {profile.is_system && (
                        <span className="badge badge-sm badge-outline">{t("System")}</span>
                      )}
                    </>
                  }
                  descriptor={
                    <>
                      {codecs.length > 0 && (
                        <span className="mr-3">
                          <span className="font-medium">{t("Codecs:")}</span>{" "}
                          {codecs.slice(0, 3).join(", ")}
                          {codecs.length > 3 && (
                            <span className="opacity-50"> +{codecs.length - 3}</span>
                          )}
                        </span>
                      )}{" "}
                      {resolutions.length > 0 && (
                        <span className="mr-3">
                          <span className="font-medium">{t("Res:")}</span>{" "}
                          {resolutions.slice(0, 2).join(", ")}
                          {resolutions.length > 2 && (
                            <span className="opacity-50"> +{resolutions.length - 2}</span>
                          )}
                        </span>
                      )}{" "}
                      {(movieMin || movieMax) && (
                        <span className="hidden sm:inline mr-3">
                          <span className="font-medium">{t("Movies:")}</span> {movieMin || "0"}-
                          {movieMax || "∞"}MB
                        </span>
                      )}{" "}
                      {(episodeMin || episodeMax) && (
                        <span className="hidden sm:inline">
                          <span className="font-medium">{t("Episodes:")}</span> {episodeMin || "0"}-
                          {episodeMax || "∞"}MB
                        </span>
                      )}
                    </>
                  }
                  actions={
                    <div className="flex items-center gap-2 ml-auto sm:ml-2">
                      <RowActions>
                        <RowAction
                          id={`edit-quality-profile-${profile.id}`}
                          icon="hero-pencil"
                          title={t("Edit")}
                          onClick={() => setEditing(profile)}
                        />
                        <RowAction
                          id={`duplicate-quality-profile-${profile.id}`}
                          icon="hero-document-duplicate"
                          title={t("Duplicate")}
                          loading={
                            duplicateMutation.isPending &&
                            duplicateMutation.variables?.id === profile.id
                          }
                          onClick={() => duplicateMutation.mutate(profile)}
                        />
                        <RowAction
                          id={`delete-quality-profile-${profile.id}`}
                          icon="hero-trash"
                          title={t("Delete")}
                          destructive
                          onClick={() => {
                            setForceDelete(false);
                            setDeleting(profile);
                          }}
                        />
                      </RowActions>
                      <div className="dropdown dropdown-end">
                        {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
                        <div
                          tabIndex={0}
                          role="button"
                          id={`export-quality-profile-${profile.id}`}
                          className="btn btn-sm btn-ghost"
                          title={t("Export")}
                          aria-label={t("Export")}
                        >
                          <HeroIcon name="hero-arrow-down-tray" className="w-4 h-4" />
                        </div>
                        <ul
                          // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors Elixir markup (UI parity)
                          tabIndex={0}
                          className="dropdown-content z-[1] menu p-2 shadow bg-base-100 rounded-box w-32"
                        >
                          <li>
                            <button type="button" onClick={() => exportProfile(profile, "json")}>
                              JSON
                            </button>
                          </li>
                          <li>
                            <button type="button" onClick={() => exportProfile(profile, "yaml")}>
                              YAML
                            </button>
                          </li>
                        </ul>
                      </div>
                    </div>
                  }
                />
              );
            }}
          />
        )}
      </div>

      {editing && (
        <QualityProfileModal
          existing={editing === "new" ? null : editing}
          customFormats={formats.data ?? []}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            showFlash({ kind: "info", text: t("Quality profile saved successfully") });
            void refresh();
          }}
        />
      )}

      {importing === "preset" && (
        <PresetsModal
          onClose={() => setImporting(null)}
          onImported={(name) => {
            setImporting(null);
            showFlash({
              kind: "info",
              text: t('Preset "%{name}" imported successfully', { name }),
            });
            void refresh();
          }}
        />
      )}
      {importing === "url" && (
        <ImportProfileModal
          onClose={() => setImporting(null)}
          onImported={() => {
            setImporting(null);
            showFlash({ kind: "info", text: t("Profile imported successfully from URL") });
            void refresh();
          }}
        />
      )}
      {deleting && (
        <Modal
          id="delete-quality-profile-modal"
          icon="hero-trash"
          tone="error"
          title={t("Delete Quality Profile?")}
          subtitle={
            forceDelete
              ? t("%{name} is currently assigned to media items.", { name: deleting.name })
              : t("Delete %{name}?", { name: deleting.name })
          }
          onClose={() => {
            setDeleting(null);
            setForceDelete(false);
          }}
        >
          {forceDelete && affected && (
            <div className="bg-base-200 p-3 rounded-box mb-4">
              <p className="text-sm">
                <span className="font-semibold">{t("Affected media items:")}</span>
                <span className="badge badge-warning badge-sm ml-2">{affected}</span>
              </p>
            </div>
          )}
          {forceDelete && (
            <p className="text-sm text-warning">
              <HeroIcon name="hero-exclamation-triangle" className="w-4 h-4 inline" />{" "}
              {t(
                "Deleting this profile will unassign it from all affected media items. They will have no quality profile assigned.",
              )}
            </p>
          )}
          <div className="modal-action">
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                setDeleting(null);
                setForceDelete(false);
              }}
            >
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={deleteMutation.isPending}
              onClick={() => deleteMutation.mutate({ id: deleting.id, force: forceDelete })}
            >
              {forceDelete ? t("Delete Anyway") : t("Delete")}
            </button>
          </div>
        </Modal>
      )}
    </AdminPage>
  );
}
