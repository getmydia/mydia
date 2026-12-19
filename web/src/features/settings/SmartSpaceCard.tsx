import { useQuery } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { api } from "../../api/client";
import { useT } from "../../i18n";
import { ConfigSourceBadge } from "../accounts/kit";
import { list, type Row, type Save, show } from "./controls";

type Rows = Record<string, Row | undefined>;

/** `SmartSpaceComponents.smart_space_card/1`. */
export function SmartSpaceCard({ rows, onSave }: { rows: Rows; onSave: Save }) {
  const t = useT();
  const enabled = rows["smart_space.enabled"];
  const unit = rows["smart_space.unit"];
  const grace = rows["smart_space.grace_days"];
  const watchedBy = rows["smart_space.watched_by"];
  const users = rows["smart_space.selected_users"];
  const people = useQuery({
    queryKey: ["admin", "smart-space-users"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/accounts/users", { params: { query: {} } });
      if (error || !data) {
        throw new Error("could not load users", { cause: error });
      }
      return data;
    },
  });
  const [draft, setDraft] = useState<Record<string, string>>({});
  if (!enabled || !unit || !grace || !watchedBy || !users) {
    return null;
  }
  const usernames = (people.data ?? [])
    .map((u) => u.username)
    .filter((n): n is string => typeof n === "string" && n !== "")
    .sort();

  const val = (row: Row) =>
    draft[row.key] ?? (row.kind === "list" ? list(row).join(",") : show(row.value));
  const set = (row: Row, value: string) => setDraft({ ...draft, [row.key]: value });
  const selected = (val(users) === "" ? [] : val(users).split(",")) as string[];
  const submit = (e: FormEvent) => {
    e.preventDefault();
    for (const row of [enabled, unit, grace, watchedBy, users]) {
      if (!row.editable || draft[row.key] === undefined) {
        continue;
      }
      onSave(row.key, draft[row.key]);
    }
    setDraft({});
  };
  const unitLabel = (v: string) =>
    v === "season" ? t("Whole seasons") : v === "episode" ? t("Single episodes") : v;
  const watchedLabel = (v: string) =>
    v === "all_started"
      ? t("Everyone who started the show")
      : v === "any"
        ? t("Any one person")
        : v === "selected"
          ? t("Selected people")
          : v;

  return (
    <div id="smart-space-settings" className="card bg-base-200 mt-4">
      <form id="smart-space-form" onSubmit={submit}>
        <div className="card-body gap-4">
          <div>
            <h3 className="card-title text-base">{t("Smart Space")}</h3>
            <p className="text-xs opacity-60">
              {t(
                "Moves watched TV to the trash for you, once everyone who matters has finished it. The usual trash retention applies from there.",
              )}
            </p>
          </div>

          <div className="flex items-center gap-2 flex-wrap">
            <span id="smart-space-enabled-label" className="font-medium">
              {t("Clean up watched TV")}
            </span>
            <ConfigSourceBadge source={enabled.source} />
            <input
              id="smart-space-enabled"
              type="checkbox"
              aria-labelledby="smart-space-enabled-label"
              name="enabled"
              value="true"
              className="toggle toggle-primary toggle-sm ml-auto"
              checked={val(enabled) === "true"}
              disabled={!enabled.editable}
              onChange={(e) => set(enabled, String(e.target.checked))}
            />
          </div>

          <label className="flex flex-col gap-1">
            <span className="font-medium flex items-center gap-2">
              {t("What to clean up")} <ConfigSourceBadge source={unit.source} />
            </span>
            <select
              id="smart-space-unit"
              name="unit"
              className="select select-sm select-bordered w-full sm:w-64"
              disabled={!unit.editable}
              value={val(unit)}
              onChange={(e) => set(unit, e.target.value)}
            >
              {(unit.options ?? ["season", "episode"]).map((v) => (
                <option key={v} value={v}>
                  {unitLabel(v)}
                </option>
              ))}
            </select>
          </label>

          <label className="flex flex-col gap-1">
            <span className="font-medium flex items-center gap-2">
              {t("Grace period (days)")} <ConfigSourceBadge source={grace.source} />
            </span>
            <input
              id="smart-space-grace-days"
              type="number"
              min="0"
              step="1"
              name="grace_days"
              value={val(grace)}
              className="input input-sm input-bordered w-full sm:w-32"
              disabled={!grace.editable}
              onChange={(e) => set(grace, e.target.value)}
            />
            <span className="text-xs opacity-60">
              {t(
                "How long a finished season or episode stays put after it was last watched, so a rewatch can still happen.",
              )}
            </span>
          </label>

          <label className="flex flex-col gap-1">
            <span className="font-medium flex items-center gap-2">
              {t("Who has to have watched it")} <ConfigSourceBadge source={watchedBy.source} />
            </span>
            <select
              id="smart-space-watched-by"
              name="watched_by"
              className="select select-sm select-bordered w-full sm:w-64"
              disabled={!watchedBy.editable}
              value={val(watchedBy)}
              onChange={(e) => set(watchedBy, e.target.value)}
            >
              {(watchedBy.options ?? ["all_started", "any", "selected"]).map((v) => (
                <option key={v} value={v}>
                  {watchedLabel(v)}
                </option>
              ))}
            </select>
          </label>

          <div className="flex flex-col gap-1">
            <span className="font-medium flex items-center gap-2">
              {t("Selected people")} <ConfigSourceBadge source={users.source} />
            </span>
            <span className="text-xs opacity-60">
              {t("Used when the rule above is Selected people.")}
            </span>
            {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
            <div
              id="smart-space-selected-users"
              className="filter"
              role="group"
              aria-label={t("Selected people")}
            >
              {usernames.map((name) => (
                <input
                  key={name}
                  id={`smart-space-user-${name}`}
                  type="checkbox"
                  className="btn btn-sm"
                  name="selected_users[]"
                  value={name}
                  aria-label={name}
                  checked={selected.includes(name)}
                  disabled={!users.editable}
                  onChange={(e) =>
                    set(
                      users,
                      (e.target.checked
                        ? [...selected, name]
                        : selected.filter((n) => n !== name)
                      ).join(","),
                    )
                  }
                />
              ))}
            </div>
          </div>

          <div className="card-actions justify-end">
            <button id="smart-space-save" type="submit" className="btn btn-primary btn-sm">
              {t("Save")}
            </button>
          </div>
        </div>
      </form>
    </div>
  );
}
