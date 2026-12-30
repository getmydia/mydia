import { useQuery } from "@tanstack/react-query";
import { api } from "../../api/client";
import { useT } from "../../i18n";
import { HeroIcon } from "./kit";

type Prefs = Record<string, unknown>;
type Save = (delta: Prefs, failure: string) => void;

/** `ProfileLive.Components.inherit_select/1`: a preference select whose blank option inherits the server default. */
function InheritSelect({
  name,
  label,
  value,
  options,
  onChange,
}: {
  name: string;
  label: string;
  value: string;
  options: readonly (readonly [string, string])[];
  onChange: (value: string) => void;
}) {
  const t = useT();
  return (
    <div>
      <label className="block">
        <span className="label mb-1 text-sm font-medium text-base-content/80">{label}</span>
        <select
          name={name}
          className="select select-bordered select-sm w-full"
          value={options.some(([v]) => v === value) ? value : ""}
          onChange={(e) => onChange(e.target.value)}
        >
          <option value="">{t("Use server default")}</option>
          {options.map(([v, text]) => (
            <option key={v} value={v}>
              {text}
            </option>
          ))}
        </select>
      </label>
    </div>
  );
}

const asValue = (v: unknown) =>
  typeof v === "string" ? v : typeof v === "boolean" ? String(v) : "";

export function AddDefaultsCard({ prefs, save }: { prefs: Prefs; save: Save }) {
  const t = useT();
  const failure = t("Could not save your add defaults");
  const libraryOptions = useQuery({
    queryKey: ["settings", "library-paths", "options"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/settings/library-paths/options");
      if (error || !data) {
        throw new Error("could not load library paths", { cause: error });
      }
      return data;
    },
  });
  const qualityProfiles = useQuery({
    queryKey: ["quality", "profiles"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/quality/profiles");
      if (error || !data) {
        throw new Error("could not load quality profiles", { cause: error });
      }
      return data;
    },
  });
  const options = libraryOptions.data ?? [];
  const pathChoices = (types: readonly string[]) =>
    options.filter((o) => types.includes(o.type)).map((o) => [o.id, o.label] as const);
  const yesNo = [
    ["true", t("Yes")],
    ["false", t("No")],
  ] as const;

  /** An empty select means "inherit", stored as null; the boolean keys store `true`/`false`. */
  const pick =
    (key: string, boolean = false) =>
    (value: string) =>
      save({ [key]: value === "" ? null : boolean ? value === "true" : value }, failure);

  return (
    <div id="add-defaults-section" className="card bg-base-100 shadow-sm">
      <div className="card-body">
        <h2 className="card-title text-lg mb-4">
          <HeroIcon name="plus-circle" className="w-5 h-5" /> {t("Add Defaults")}
        </h2>
        <p className="text-sm text-base-content/60 mb-3">
          {t(
            'Override what happens when you add a movie or TV show. Leave a field on "Use server default" to follow the instance-wide setting.',
          )}
        </p>
        <form
          id="profile-add-defaults-form"
          className="space-y-4"
          onSubmit={(e) => e.preventDefault()}
        >
          <InheritSelect
            name="add_movie_library_path_id"
            label={t("Movie library")}
            value={asValue(prefs.add_movie_library_path_id)}
            options={pathChoices(["movies", "mixed"])}
            onChange={pick("add_movie_library_path_id")}
          />
          <InheritSelect
            name="add_series_library_path_id"
            label={t("TV library")}
            value={asValue(prefs.add_series_library_path_id)}
            options={pathChoices(["series", "mixed"])}
            onChange={pick("add_series_library_path_id")}
          />
          <InheritSelect
            name="add_quality_profile_id"
            label={t("Quality profile")}
            value={asValue(prefs.add_quality_profile_id)}
            options={(qualityProfiles.data ?? []).map((p) => [String(p.id), p.name] as const)}
            onChange={pick("add_quality_profile_id")}
          />
          <InheritSelect
            name="add_season_monitoring"
            label={t("Season monitoring")}
            value={asValue(prefs.add_season_monitoring)}
            options={[
              ["all", t("All seasons")],
              ["first", t("First season")],
              ["first_episode", t("First episode")],
              ["future", t("Future only")],
              ["none", t("None")],
            ]}
            onChange={pick("add_season_monitoring")}
          />
          <InheritSelect
            name="add_monitored"
            label={t("Monitored on add")}
            value={asValue(prefs.add_monitored)}
            options={yesNo}
            onChange={pick("add_monitored", true)}
          />
          <InheritSelect
            name="add_search_on_add"
            label={t("Search for a release on add")}
            value={asValue(prefs.add_search_on_add)}
            options={yesNo}
            onChange={pick("add_search_on_add", true)}
          />
        </form>
      </div>
    </div>
  );
}
