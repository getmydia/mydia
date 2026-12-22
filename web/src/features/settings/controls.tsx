import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { HeroIcon } from "../accounts/kit";

export type Row = components["schemas"]["SettingRow"];
export type Save = (key: string, value: string) => void;

export const show = (v: unknown) => (v === null || v === undefined ? "" : String(v));

/** A list setting's value as the list of strings it holds. */
export const list = (row: Row | undefined): string[] =>
  Array.isArray(row?.value) ? (row.value as unknown[]).map(String) : [];

/** `Mydia.Config.Schema.AuthChangeset.oidc_default_roles/0` and `MinimumAvailabilityLabels`, by msgid. */
function optionLabel(key: string, value: string, t: (msgid: string) => string): string {
  if (key === "auth.oidc_default_role") {
    return { guest: t("Guest"), readonly: t("Read Only"), user: t("User") }[value] ?? value;
  }
  if (key === "media.minimum_availability") {
    return (
      { announced: t("Announced"), in_cinemas: t("In cinemas"), released: t("Released") }[value] ??
      value
    );
  }
  return value;
}

/** `AdminSettingsLive.Components.setting_value_control/1`. */
export function SettingControl({ row, onSave }: { row: Row; onSave: (value: string) => void }) {
  const t = useT();
  const label = serverText(row.label);
  const value = show(row.value);
  const editable = row.editable;

  if (row.kind === "bool") {
    const on = row.value === true;
    if (!editable) {
      return (
        <span className={`badge ${on ? "badge-success" : "badge-ghost"}`}>
          {on ? t("Enabled") : t("Disabled")}
        </span>
      );
    }
    return (
      <label className="label cursor-pointer gap-2">
        <span className="label-text text-xs">{on ? t("On") : t("Off")}</span>
        <input
          type="checkbox"
          className="toggle toggle-primary toggle-sm"
          value="true"
          checked={on}
          onChange={() => onSave(String(!on))}
        />
      </label>
    );
  }
  if (row.key.includes("secret") || row.key.includes("key")) {
    return (
      <span className="opacity-40 font-mono">
        <HeroIcon name="lock-closed" className="w-4 h-4 inline" /> ••••••••
      </span>
    );
  }
  if ((value === "" || row.value === null) && !editable) {
    return <span className="badge badge-ghost badge-sm">{t("Not set")}</span>;
  }
  if (row.kind === "select" && row.options) {
    if (!editable) {
      return <kbd className="kbd kbd-sm">{optionLabel(row.key, value, t)}</kbd>;
    }
    return (
      <form
        id={`setting-form-${row.key.replaceAll(".", "-")}`}
        onSubmit={(e) => e.preventDefault()}
      >
        <select
          name={`settings[${row.key}]`}
          aria-label={label}
          className="select select-sm select-bordered w-full sm:w-44"
          value={value}
          onChange={(e) => onSave(e.target.value)}
        >
          {row.options.map((o) => (
            <option key={o} value={o}>
              {optionLabel(row.key, o, t)}
            </option>
          ))}
        </select>
      </form>
    );
  }
  if (!editable) {
    return <kbd className="kbd kbd-sm font-mono">{value}</kbd>;
  }
  return (
    <label className="input input-sm input-bordered flex items-center gap-2 w-full sm:w-44">
      <input
        // Remount when the stored value changes so the field shows what was saved.
        key={value}
        type={row.kind === "int" ? "number" : "text"}
        className="grow font-mono text-sm"
        defaultValue={value}
        placeholder={row.placeholder ?? ""}
        onBlur={(e) => e.currentTarget.value !== value && onSave(e.currentTarget.value)}
      />
      {row.kind === "int" && <HeroIcon name="hashtag" className="w-3 h-3 opacity-40" />}
    </label>
  );
}
