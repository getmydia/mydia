import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { useT } from "../../i18n";
import { type Flash, FlashBanner, check } from "../accounts/adminUi";
import { LANGUAGES } from "../accounts/ProfilePage";
import { ThemesSection } from "./ThemesSection";

type Row = components["schemas"]["SettingRow"];

export const settingsKey = ["admin", "settings"] as const;
registerEventInvalidations("settings.config_reloaded", [[...settingsKey]]);

const generalQuery = {
  queryKey: settingsKey,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/settings/general");
    if (error || !data) throw new Error("could not load settings", { cause: error });
    return data;
  },
};

const DEFAULT_LOCALE_KEY = "ui.default_locale";

const slug = (s: string) => s.toLowerCase().replace(/[^a-z0-9]+/g, "-");
const show = (v: unknown) => (v === null || v === undefined ? "" : String(v));

export function SettingsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const general = useQuery(generalQuery);
  const [flash, setFlash] = useState<Flash | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Settings")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: settingsKey });

  const save = useMutation({
    mutationFn: async ({ key, value }: { key: string; value: string }) => {
      const { error, response } = await api.PUT("/api/v1/settings/general/{key}", {
        params: { path: { key } },
        body: { value },
      });
      check(response.ok, error);
    },
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Setting updated successfully") });
      void refresh();
    },
    onError: () => {
      setFlash({ kind: "error", text: t("Invalid setting value") });
      void refresh();
    },
  });

  const remove = useMutation({
    mutationFn: async ({ id }: { id: string; key: string }) => {
      const { error, response } = await api.DELETE("/api/v1/settings/invalid/{id}", {
        params: { path: { id } },
      });
      check(response.ok, error);
    },
    onSuccess: (_, { key }) => {
      setFlash({ kind: "info", text: t("Removed %{key}", { key }) });
      void refresh();
    },
    onError: (_, { key }) => {
      setFlash({ kind: "error", text: t("Failed to remove %{key}", { key }) });
      void refresh();
    },
  });

  const onSave = (row: Row, value: string) => save.mutate({ key: row.key, value });
  const categories = general.data?.categories ?? [];
  const languageCategory = categories.find((c) => c.name === "Language");

  return (
    <div className="space-y-6 p-4">
      <h1 className="text-3xl font-bold">{t("Configuration")}</h1>
      <FlashBanner flash={flash} />
      {general.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {general.data && general.data.invalid.length > 0 && (
        <div id="invalid-config-settings" className="alert alert-warning items-start">
          <div className="w-full">
            <h3 className="font-bold">{t("Some saved settings are not being applied")}</h3>
            <p className="text-sm">
              {t(
                "These rows name a setting that no longer exists, or hold a value of the wrong type. They are skipped so the rest of your configuration still applies. Removing them is safe.",
              )}
            </p>
            <ul className="mt-3 space-y-2">
              {general.data.invalid.map((item) => (
                <li key={item.id} className="flex items-center justify-between gap-3">
                  <span className="font-mono text-sm">{item.reason}</span>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm text-error"
                    disabled={remove.isPending}
                    onClick={() => remove.mutate({ id: item.id, key: item.key })}
                  >
                    {t("Remove")}
                  </button>
                </li>
              ))}
            </ul>
          </div>
        </div>
      )}

      <ThemesSection onFlash={setFlash} />

      {languageCategory && (
        <section id="language-settings" aria-labelledby="language-settings-title" className="space-y-2">
          <h2 id="language-settings-title" className="text-xl font-semibold">
            {t("Language")}
          </h2>
          <div className="divide-y divide-base-300 rounded-box bg-base-200">
            {languageCategory.rows.map((row) =>
              row.key === DEFAULT_LOCALE_KEY ? (
                <div key={row.key} className="flex flex-wrap items-center justify-between gap-3 p-4" data-setting={row.key}>
                  <div>
                    <div className="font-medium">
                      <label htmlFor="language-ui-language">{t("Interface language")}</label>{" "}
                      <SourceBadge source={row.source} />
                    </div>
                    <p className="text-sm text-base-content/70">
                      {t("Used when a user picks Automatic and their browser asks for no language Mydia has.")}
                    </p>
                  </div>
                  <select
                    id="language-ui-language"
                    className="select select-sm select-bordered w-full sm:w-44"
                    disabled={!row.editable}
                    value={show(row.value)}
                    onChange={(e) => onSave(row, e.target.value)}
                  >
                    {(row.options ?? LANGUAGES.map(([code]) => code)).map((code) => (
                      <option key={code} value={code}>
                        {LANGUAGES.find(([c]) => c === code)?.[1] ?? code}
                      </option>
                    ))}
                  </select>
                </div>
              ) : (
                <div key={row.key} data-setting={row.key} className="flex flex-wrap items-center justify-between gap-3 p-4">
                  <div className="min-w-0">
                    <span className="font-medium">{t(row.label)}</span> <SourceBadge source={row.source} />
                    <div className="font-mono text-xs text-base-content/50">{row.key}</div>
                  </div>
                  <Control row={row} onSave={(value) => onSave(row, value)} />
                </div>
              ),
            )}
          </div>
        </section>
      )}

      {categories.map((category) => {
        if (category.name === "Language") return null;
        const rows = category.rows;
        return (
          <section key={category.name} id={`settings-${slug(category.name)}`} className="space-y-2">
            <h2 className="text-xl font-semibold">{t(category.name)}</h2>
            {rows.length === 0 ? (
              <p className="text-base-content/70">{t("No settings in this category.")}</p>
            ) : (
              <div className="divide-y divide-base-300 rounded-box bg-base-200">
                {rows.map((row) => (
                  <div
                    key={row.key}
                    data-setting={row.key}
                    className="flex flex-wrap items-center justify-between gap-3 p-4"
                  >
                    <div className="min-w-0">
                      <span className="font-medium">{t(row.label)}</span> <SourceBadge source={row.source} />
                      <div className="font-mono text-xs text-base-content/50">{row.key}</div>
                    </div>
                    <Control row={row} onSave={(value) => onSave(row, value)} />
                  </div>
                ))}
              </div>
            )}
          </section>
        );
      })}

      <div className="flex flex-wrap justify-center gap-3 text-xs opacity-60 sm:gap-4">
        <span className="flex items-center gap-1">
          <span className="badge badge-info badge-xs">ENV</span> {t("Environment (read-only)")}
        </span>
        <span className="flex items-center gap-1">
          <span className="badge badge-primary badge-xs">DB</span> {t("Database stored")}
        </span>
        <span className="flex items-center gap-1">
          <span className="badge badge-secondary badge-xs">YAML</span> {t("Config file")}
        </span>
        <span className="flex items-center gap-1">
          <span className="badge badge-ghost badge-xs">{t("Default")}</span> {t("Built-in value")}
        </span>
      </div>
    </div>
  );
}

function SourceBadge({ source }: { source: Row["source"] }) {
  const t = useT();
  switch (source) {
    case "environment_variable":
      return <span className="badge badge-info badge-xs">ENV</span>;
    case "database":
      return <span className="badge badge-primary badge-xs">DB</span>;
    case "yaml":
      return <span className="badge badge-secondary badge-xs">YAML</span>;
    default:
      return <span className="badge badge-ghost badge-xs">{t("Default")}</span>;
  }
}

function Control({ row, onSave }: { row: Row; onSave: (value: string) => void }) {
  const t = useT();
  const label = t(row.label);
  const value = show(row.value);

  if (row.kind === "bool") {
    const on = row.value === true;
    if (!row.editable) {
      return <span className={`badge ${on ? "badge-success" : "badge-ghost"}`}>{on ? t("Enabled") : t("Disabled")}</span>;
    }
    return (
      <label className="label cursor-pointer gap-2">
        <span className="label-text text-xs">{on ? t("On") : t("Off")}</span>
        <input
          type="checkbox"
          className="toggle toggle-primary toggle-sm"
          aria-label={label}
          checked={on}
          onChange={() => onSave(String(!on))}
        />
      </label>
    );
  }
  if (row.secret) {
    if (!row.editable) {
      return <span className="font-mono opacity-40">{value === "" ? t("Not set") : "••••••••"}</span>;
    }
    return (
      <div className="flex items-center gap-2">
        <span className="font-mono text-xs opacity-60">{value === "" ? t("Not set") : "••••••••"}</span>
        <input
          key={value}
          type="password"
          aria-label={label}
          className="input input-sm input-bordered w-full font-mono sm:w-44"
          defaultValue=""
          placeholder={t("Enter a new value")}
          onBlur={(e) => {
            const next = e.currentTarget.value;
            if (next !== "") {
              onSave(next);
              e.currentTarget.value = "";
            }
          }}
        />
      </div>
    );
  }
  if (value === "" && !row.editable) {
    return <span className="badge badge-ghost badge-sm">{t("Not set")}</span>;
  }
  if (row.kind === "select" && row.options) {
    if (!row.editable) return <kbd className="kbd kbd-sm">{value}</kbd>;
    return (
      <select
        aria-label={label}
        className="select select-sm select-bordered w-full sm:w-44"
        value={value}
        onChange={(e) => onSave(e.target.value)}
      >
        {row.options.map((o) => (
          <option key={o} value={o}>
            {o}
          </option>
        ))}
      </select>
    );
  }
  if (!row.editable) return <kbd className="kbd kbd-sm font-mono">{value}</kbd>;
  return (
    <input
      // Remount when the stored value changes so the field shows what was saved.
      key={value}
      aria-label={label}
      type={row.kind === "int" ? "number" : "text"}
      className="input input-sm input-bordered w-full font-mono sm:w-44"
      defaultValue={value}
      placeholder={row.placeholder ?? ""}
      onBlur={(e) => e.currentTarget.value !== value && onSave(e.currentTarget.value)}
    />
  );
}
