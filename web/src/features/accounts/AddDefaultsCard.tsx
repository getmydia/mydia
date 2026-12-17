import { useQuery } from "@tanstack/react-query";
import { api } from "../../api/client";
import { useT } from "../../i18n";

type Prefs = Record<string, unknown>;
type Save = (delta: Prefs, failure: string) => void;

const str = (value: unknown, fallback: string) => (typeof value === "string" && value !== "" ? value : fallback);

export function AddDefaultsCard({ prefs, save }: { prefs: Prefs; save: Save }) {
  const t = useT();
  const failure = t("Could not save your add defaults");
  const libraryOptions = useQuery({
    queryKey: ["settings", "library-paths", "options"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/settings/library-paths/options");
      if (error || !data) throw new Error("could not load library paths", { cause: error });
      return data;
    },
  });
  const qualityProfiles = useQuery({
    queryKey: ["quality", "profiles"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/quality/profiles");
      if (error || !data) throw new Error("could not load quality profiles", { cause: error });
      return data;
    },
  });
  const options = libraryOptions.data ?? [];
  const moviePaths = options.filter((o) => o.type === "movies" || o.type === "mixed");
  const seriesPaths = options.filter((o) => o.type === "series" || o.type === "mixed");
  const movieValue = str(prefs.add_movie_library_path_id, "");
  const seriesValue = str(prefs.add_series_library_path_id, "");
  const qualityValue = str(prefs.add_quality_profile_id, "");

  const pathSelect = (
    label: string,
    value: string,
    choices: typeof options,
    key: string,
  ) => (
    <label className="form-control w-full">
      <span className="label-text mb-1 block font-medium">{label}</span>
      <select
        className="select select-bordered w-full"
        value={choices.some((o) => o.id === value) ? value : ""}
        onChange={(e) => save({ [key]: e.target.value === "" ? null : e.target.value }, failure)}
      >
        <option value="">{t("No default")}</option>
        {choices.map((option) => (
          <option key={option.id} value={option.id}>
            {option.label}
          </option>
        ))}
      </select>
    </label>
  );

  return (
    <section id="add-defaults-section" className="card bg-base-100 shadow-sm">
      <div className="card-body">
        <h2 className="card-title mb-4 text-lg">{t("Add Defaults")}</h2>
        <p className="mb-4 text-sm text-base-content/60">
          {t("These defaults are applied when you add a movie or series to your library.")}
        </p>
        <div className="space-y-4">
          <label className="flex items-center gap-3">
            <input
              type="checkbox"
              className="toggle toggle-primary"
              checked={prefs.add_monitored !== false}
              onChange={(e) => save({ add_monitored: e.target.checked }, failure)}
            />
            <span>{t("Monitor newly added items")}</span>
          </label>
          <label className="flex items-center gap-3">
            <input
              type="checkbox"
              className="toggle toggle-primary"
              checked={prefs.add_search_on_add === true}
              onChange={(e) => save({ add_search_on_add: e.target.checked }, failure)}
            />
            <span>{t("Search for releases after adding")}</span>
          </label>
          <label className="form-control w-full">
            <span className="label-text mb-1 block font-medium">{t("Season monitoring")}</span>
            <select
              className="select select-bordered w-full"
              value={str(prefs.add_season_monitoring, "all")}
              onChange={(e) => save({ add_season_monitoring: e.target.value }, failure)}
            >
              <option value="all">{t("All seasons")}</option>
              <option value="first">{t("First season")}</option>
              <option value="future">{t("Future seasons")}</option>
              <option value="none">{t("None")}</option>
            </select>
          </label>
          {pathSelect(t("Default movie library"), movieValue, moviePaths, "add_movie_library_path_id")}
          {pathSelect(t("Default series library"), seriesValue, seriesPaths, "add_series_library_path_id")}
          <label className="form-control w-full">
            <span className="label-text mb-1 block font-medium">{t("Default quality profile")}</span>
            <select
              className="select select-bordered w-full"
              value={qualityValue}
              onChange={(e) => save({ add_quality_profile_id: e.target.value === "" ? null : e.target.value }, failure)}
            >
              <option value="">{t("No default")}</option>
              {(qualityProfiles.data ?? []).map((profile) => (
                <option key={profile.id} value={profile.id}>
                  {profile.name}
                </option>
              ))}
            </select>
          </label>
        </div>
      </div>
    </section>
  );
}
