import { useQuery } from "@tanstack/react-query";
import { useMemo, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useMe } from "../../app/auth";
import { useT } from "../../i18n";
import { HeroIcon } from "../collections/heroIcons";
import type { AddMediaConfig, DiscoverMediaType } from "./libraryApi";

type LibraryOption = components["schemas"]["LibraryPathOption"];
type QualityProfile = components["schemas"]["QualityProfileView"];
type SeasonMonitoring = "all" | "first" | "future" | "none";

const NO_LIBRARIES: LibraryOption[] = [];

/** The libraries an add may land in, by media type (`MediaAddHelpers.candidate_libraries/1`). */
export function useCandidateLibraries() {
  const options = useQuery({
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
  const libraries = options.data ?? NO_LIBRARIES;
  return useMemo(
    () => ({
      isPending: options.isPending,
      movie: libraries.filter((o) => o.type === "movies" || o.type === "mixed"),
      tv_show: libraries.filter((o) => o.type === "series" || o.type === "mixed"),
    }),
    [libraries, options.isPending],
  );
}

/**
 * The state of the add settings: they open on the user's add preferences, then
 * the instance defaults. With `automaticLibrary` the library opens on
 * Automatic, a null the server resolves once the title is known.
 */
export function useAddConfig(
  mediaType: DiscoverMediaType,
  { automaticLibrary = false }: { automaticLibrary?: boolean } = {},
) {
  const me = useMe();
  const prefs = (me.data?.preferences ?? {}) as Record<string, unknown>;
  const libraries = useCandidateLibraries()[mediaType];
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
  const profiles = qualityProfiles.data ?? [];

  const pref = (key: string) => (typeof prefs[key] === "string" ? prefs[key] : null);
  // Null until the user picks: "" is a pick too (Automatic, or the server default).
  const [libraryChoice, setLibraryPathId] = useState<string | null>(null);
  const [profileChoice, setQualityProfileId] = useState<string | null>(null);
  const preferredLibrary = pref(
    mediaType === "movie" ? "add_movie_library_path_id" : "add_series_library_path_id",
  );
  const defaultLibrary = automaticLibrary
    ? undefined
    : (libraries.find((library) => library.id === preferredLibrary) ?? libraries[0]);
  const preferredProfile = pref("add_quality_profile_id");
  const defaultProfile =
    profiles.find((profile) => profile.id === preferredProfile) ??
    profiles.find((profile) => profile.is_default);
  const libraryPathId = libraryChoice ?? defaultLibrary?.id ?? "";
  const qualityProfileId = profileChoice ?? defaultProfile?.id ?? "";

  const [monitored, setMonitored] = useState(() =>
    typeof prefs.add_monitored === "boolean" ? prefs.add_monitored : true,
  );
  const [seasonMonitoring, setSeasonMonitoring] = useState<SeasonMonitoring>(() => {
    const value = prefs.add_season_monitoring;
    return value === "first" || value === "future" || value === "none" ? value : "all";
  });
  const [searchOnAdd, setSearchOnAdd] = useState(() =>
    typeof prefs.add_search_on_add === "boolean" ? prefs.add_search_on_add : true,
  );

  const config: AddMediaConfig = {
    libraryPathId: libraryPathId || null,
    qualityProfileId: qualityProfileId || null,
    monitored,
    seasonMonitoring: mediaType === "tv_show" ? seasonMonitoring : null,
    searchNow: searchOnAdd,
  };
  return {
    mediaType,
    automaticLibrary,
    libraries,
    profiles,
    libraryPathId,
    setLibraryPathId,
    qualityProfileId,
    setQualityProfileId,
    monitored,
    setMonitored,
    seasonMonitoring,
    setSeasonMonitoring,
    searchOnAdd,
    setSearchOnAdd,
    config,
  };
}

/**
 * `AddMediaComponents.add_config_fields/1`: library, quality profile,
 * monitoring, season monitoring and, unless hidden, search on add.
 */
export function AddConfigFields({
  form,
  showSearchOnAdd = true,
}: {
  form: ReturnType<typeof useAddConfig>;
  showSearchOnAdd?: boolean;
}) {
  const t = useT();
  const monitorLabel =
    form.mediaType === "movie" ? t("Monitor this movie") : t("Monitor this series");
  return (
    <>
      <div className="form-control mb-4">
        <label className="label" htmlFor="add-config-library">
          <span className="label-text font-semibold">{t("Library")}</span>
          {!form.automaticLibrary && (
            <span className="label-text-alt text-error" aria-hidden="true">
              *
            </span>
          )}
        </label>
        {form.libraries.length === 0 ? (
          <div className="alert alert-warning">
            <HeroIcon name="exclamation-triangle" className="h-5 w-5" />
            <span>{t("No library paths configured. Please configure a library path first.")}</span>
          </div>
        ) : (
          <>
            <select
              id="add-config-library"
              name="config[library_path_id]"
              className="select select-bordered"
              value={form.libraryPathId}
              required={!form.automaticLibrary}
              onChange={(e) => form.setLibraryPathId(e.target.value)}
            >
              <option value="">
                {form.automaticLibrary ? t("Automatic") : t("Select a library...")}
              </option>
              {form.libraries.map((path) => (
                <option key={path.id} value={path.id}>
                  {path.label}
                </option>
              ))}
            </select>
            {form.automaticLibrary && (
              <span className="label-text-alt mt-1 text-base-content/60">
                {t("Automatic uses the library its franchise is in, else your default.")}
              </span>
            )}
          </>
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
          value={form.qualityProfileId}
          onChange={(e) => form.setQualityProfileId(e.target.value)}
        >
          <option value="">{t("Use server default")}</option>
          {form.profiles.map((profile) => (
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
            checked={form.monitored}
            onChange={(e) => form.setMonitored(e.target.checked)}
          />
          <div>
            <span className="label-text font-semibold">{monitorLabel}</span>
            <p className="text-xs text-base-content/60">
              {t("Automatically search for and download new releases")}
            </p>
          </div>
        </label>
      </div>

      {form.mediaType === "tv_show" && (
        <div className="form-control mb-4">
          <label className="label" htmlFor="add-config-season-monitoring">
            <span className="label-text font-semibold">{t("Season Monitoring")}</span>
          </label>
          <select
            id="add-config-season-monitoring"
            name="config[season_monitoring]"
            className="select select-bordered"
            value={form.seasonMonitoring}
            onChange={(e) => form.setSeasonMonitoring(e.target.value as SeasonMonitoring)}
          >
            <option value="all">{t("Monitor All Seasons")}</option>
            <option value="first">{t("Monitor First Season Only")}</option>
            <option value="future">{t("Monitor Future Seasons")}</option>
            <option value="none">{t("Don't Monitor Any Seasons")}</option>
          </select>
        </div>
      )}

      {showSearchOnAdd && (
        <div className="form-control mb-6">
          <label className="label cursor-pointer justify-start gap-4 whitespace-normal">
            <input
              type="checkbox"
              name="config[search_on_add]"
              className="toggle toggle-primary"
              aria-label={t("Search on Add")}
              checked={form.searchOnAdd}
              onChange={(e) => form.setSearchOnAdd(e.target.checked)}
            />
            <div>
              <span className="label-text font-semibold">{t("Search on Add")}</span>
              <p className="text-xs text-base-content/60">
                {t("Trigger an immediate search for this media after adding")}
              </p>
            </div>
          </label>
        </div>
      )}
    </>
  );
}
