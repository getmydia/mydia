import { useQuery } from "@tanstack/react-query";
import { useEffect, useMemo, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useMe } from "../../app/auth";
import { posterUrl } from "../../app/media";
import { useT } from "../../i18n";
import { HeroIcon } from "../collections/heroIcons";
import type { Item } from "./DiscoverParts";
import type { AddMediaConfig, DiscoverMediaType } from "./libraryApi";

type LibraryOption = components["schemas"]["LibraryPathOption"];
type QualityProfile = components["schemas"]["QualityProfileView"];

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
  const me = useMe();
  const prefs = (me.data?.preferences ?? {}) as Record<string, unknown>;

  const libraryOptions = useQuery({
    queryKey: ["settings", "library-paths", "options"],
    queryFn: async (): Promise<LibraryOption[]> => {
      const { data, error } = await api.GET("/api/v1/settings/library-paths/options");
      if (error || !data) {
        throw new Error("could not load library paths", { cause: error });
      }
      return data;
    },
    retry: false,
  });
  const qualityProfiles = useQuery({
    queryKey: ["quality", "profiles"],
    queryFn: async (): Promise<QualityProfile[]> => {
      const { data, error } = await api.GET("/api/v1/quality/profiles");
      if (error || !data) {
        throw new Error("could not load quality profiles", { cause: error });
      }
      return data;
    },
    retry: false,
  });

  const libraries = useMemo(() => {
    const allowed = mediaType === "movie" ? ["movies", "mixed"] : ["series", "mixed"];
    return (libraryOptions.data ?? []).filter((o) => allowed.includes(o.type));
  }, [libraryOptions.data, mediaType]);
  const profiles = qualityProfiles.data ?? [];

  const [libraryPathId, setLibraryPathId] = useState("");
  const [qualityProfileId, setQualityProfileId] = useState("");
  const [monitored, setMonitored] = useState(() =>
    typeof prefs.add_monitored === "boolean" ? prefs.add_monitored : true,
  );
  const [seasonMonitoring, setSeasonMonitoring] = useState<"all" | "first" | "future" | "none">(
    () => {
      const value = prefs.add_season_monitoring;
      return value === "first" || value === "future" || value === "none" ? value : "all";
    },
  );
  const [searchOnAdd, setSearchOnAdd] = useState(() =>
    typeof prefs.add_search_on_add === "boolean" ? prefs.add_search_on_add : true,
  );

  useEffect(() => {
    const [firstLibrary] = libraries;
    if (libraryPathId || !firstLibrary) {
      return;
    }
    const prefKey =
      mediaType === "movie" ? "add_movie_library_path_id" : "add_series_library_path_id";
    const preferred = typeof prefs[prefKey] === "string" ? (prefs[prefKey] as string) : null;
    const chosen =
      preferred && libraries.some((l) => l.id === preferred) ? preferred : firstLibrary.id;
    setLibraryPathId(chosen);
  }, [libraryPathId, libraries, mediaType, prefs]);

  useEffect(() => {
    if (qualityProfileId || profiles.length === 0) {
      return;
    }
    const preferred =
      typeof prefs.add_quality_profile_id === "string"
        ? (prefs.add_quality_profile_id as string)
        : null;
    const chosen =
      (preferred && profiles.find((p) => p.id === preferred)?.id) ||
      profiles.find((p) => p.is_default)?.id ||
      "";
    setQualityProfileId(chosen);
  }, [qualityProfileId, profiles, prefs]);

  const title = item.title ?? item.name ?? item.original_title ?? item.original_name ?? "";
  const overview = item.overview;
  const monitorLabel = mediaType === "movie" ? t("Monitor this movie") : t("Monitor this series");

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
            onSubmit({
              libraryPathId: libraryPathId || null,
              qualityProfileId: qualityProfileId || null,
              monitored,
              seasonMonitoring: mediaType === "tv_show" ? seasonMonitoring : null,
              searchNow: searchOnAdd,
            });
          }}
        >
          <div className="form-control mb-4">
            <label className="label" htmlFor="add-config-library">
              <span className="label-text font-semibold">{t("Library")}</span>
              <span className="label-text-alt text-error" aria-hidden="true">
                *
              </span>
            </label>
            {libraries.length === 0 ? (
              <div className="alert alert-warning">
                <HeroIcon name="exclamation-triangle" className="h-5 w-5" />
                <span>
                  {t("No library paths configured. Please configure a library path first.")}
                </span>
              </div>
            ) : (
              <select
                id="add-config-library"
                name="config[library_path_id]"
                className="select select-bordered"
                value={libraryPathId}
                required
                onChange={(e) => setLibraryPathId(e.target.value)}
              >
                <option value="">{t("Select a library...")}</option>
                {libraries.map((path) => (
                  <option key={path.id} value={path.id}>
                    {path.label}
                  </option>
                ))}
              </select>
            )}
          </div>

          <div className="form-control mb-4">
            <label className="label" htmlFor="add-config-quality-profile">
              <span className="label-text font-semibold">{t("Quality Profile")}</span>
            </label>
            <select
              id="add-config-quality-profile"
              name="config[quality_profile_id]"
              className="select select-bordered"
              value={qualityProfileId}
              onChange={(e) => setQualityProfileId(e.target.value)}
            >
              <option value="">{t("Use server default")}</option>
              {profiles.map((profile) => (
                <option key={profile.id} value={profile.id}>
                  {profile.name}
                </option>
              ))}
            </select>
          </div>

          <div className="form-control mb-4">
            <label className="label cursor-pointer justify-start gap-4 whitespace-normal">
              <input
                type="checkbox"
                name="config[monitored]"
                className="toggle toggle-primary"
                aria-label={monitorLabel}
                checked={monitored}
                onChange={(e) => setMonitored(e.target.checked)}
              />
              <div>
                <span className="label-text font-semibold">{monitorLabel}</span>
                <p className="text-xs text-base-content/60">
                  {t("Automatically search for and download new releases")}
                </p>
              </div>
            </label>
          </div>

          {mediaType === "tv_show" && (
            <div className="form-control mb-4">
              <label className="label" htmlFor="add-config-season-monitoring">
                <span className="label-text font-semibold">{t("Season Monitoring")}</span>
              </label>
              <select
                id="add-config-season-monitoring"
                name="config[season_monitoring]"
                className="select select-bordered"
                value={seasonMonitoring}
                onChange={(e) =>
                  setSeasonMonitoring(e.target.value as "all" | "first" | "future" | "none")
                }
              >
                <option value="all">{t("Monitor All Seasons")}</option>
                <option value="first">{t("Monitor First Season Only")}</option>
                <option value="future">{t("Monitor Future Seasons")}</option>
                <option value="none">{t("Don't Monitor Any Seasons")}</option>
              </select>
            </div>
          )}

          <div className="form-control mb-6">
            <label className="label cursor-pointer justify-start gap-4 whitespace-normal">
              <input
                type="checkbox"
                name="config[search_on_add]"
                className="toggle toggle-primary"
                aria-label={t("Search on Add")}
                checked={searchOnAdd}
                onChange={(e) => setSearchOnAdd(e.target.checked)}
              />
              <div>
                <span className="label-text font-semibold">{t("Search on Add")}</span>
                <p className="text-xs text-base-content/60">
                  {t("Trigger an immediate search for this media after adding")}
                </p>
              </div>
            </label>
          </div>

          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("Cancel")}
            </button>
            <button type="submit" className="btn btn-primary" disabled={libraries.length === 0}>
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
