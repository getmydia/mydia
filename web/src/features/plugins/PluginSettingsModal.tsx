import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useMemo, useState } from "react";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { errorText, Modal } from "../accounts/adminUi";
import { ConfigSourceBadge } from "../accounts/kit";
import { type PluginConfig, pluginsKeys, putCeilings, updateSettings } from "./api";
import { asMap, asStringList, eventTypeTitle, isMap } from "./presentation";

const CEILING_ROLES = ["admin", "user", "guest", "readonly"] as const;
const DEFAULT_CEILINGS: Record<string, string> = {
  admin: "always",
  user: "always",
  guest: "session",
  readonly: "none",
};

function ceilingOptions(t: ReturnType<typeof useT>): { label: string; value: string }[] {
  return [
    { label: t("Nothing"), value: "none" },
    { label: t("Ask every time"), value: "once" },
    { label: t("Up to a session"), value: "session" },
    { label: t("Up to always"), value: "always" },
  ];
}

function roleLabel(t: ReturnType<typeof useT>, role: string): string {
  switch (role) {
    case "admin":
      return t("Admin");
    case "user":
      return t("User");
    case "guest":
      return t("Guest");
    default:
      return t("Readonly");
  }
}

function parseEventSetting(value: unknown): string[] | null {
  if (Array.isArray(value)) {
    return asStringList(value);
  }
  if (typeof value === "string") {
    return value
      .split(",")
      .map((item) => item.trim())
      .filter((item) => item !== "");
  }
  return null;
}

function selectedEvents(plugin: PluginConfig, field: Record<string, unknown>): string[] {
  const subscribed = asStringList(asMap(plugin.capabilities)["events:subscribe"]);
  const key = typeof field.key === "string" ? field.key : "";
  const current = asMap(plugin.settings)[key];
  const parsed =
    current === undefined || current === null
      ? parseEventSetting(field.default)
      : parseEventSetting(current);
  const chosen = parsed ?? subscribed;
  return subscribed.filter((event) => chosen.includes(event));
}

function visibleField(
  field: Record<string, unknown>,
  values: Record<string, string | string[]>,
): boolean {
  const visible = field.visible_when;
  if (!isMap(visible)) {
    return true;
  }
  return Object.entries(visible).every(([key, allowed]) => {
    const value = String(values[key] ?? "");
    const list = Array.isArray(allowed) ? allowed.map(String) : [String(allowed)];
    return list.includes(value);
  });
}

function fieldLabel(field: Record<string, unknown>): string {
  const label = field.label;
  const key = field.key;
  if (typeof label === "string" && label !== "") {
    return label;
  }
  return typeof key === "string" ? key : "";
}

function urlHint(t: ReturnType<typeof useT>, field: Record<string, unknown>): string | undefined {
  const parts: string[] = [];
  if (typeof field.hint === "string" && field.hint !== "") {
    parts.push(field.hint);
  }
  if (field.allow_private === true) {
    parts.push(
      t(
        "This address may be on your local network. Saving it lets the plugin reach that one host.",
      ),
    );
  }
  return parts.length > 0 ? parts.join(" ") : undefined;
}

function hintOf(field: Record<string, unknown>): string | undefined {
  return typeof field.hint === "string" ? field.hint : undefined;
}

// A blank secret is never reported: the browser cannot tell a missing one from a stored one.
function missingValue(
  plugin: PluginConfig,
  field: Record<string, unknown>,
  values: Record<string, string | string[]>,
): boolean {
  const key = typeof field.key === "string" ? field.key : "";
  if (field.required !== true || field.type === "secret" || plugin.env_keys.includes(key)) {
    return false;
  }
  const value = values[key] ?? "";
  return (typeof value === "string" ? value.trim() : value).length === 0;
}

function FieldNotes({ id, hint, missing }: { id: string; hint?: string; missing: boolean }) {
  const t = useT();
  return (
    <>
      {hint && <p className="text-xs text-base-content/60">{hint}</p>}
      {missing && (
        <p id={`${id}-error`} className="text-xs text-error">
          {t("Fill this in to continue.")}
        </p>
      )}
    </>
  );
}

export function PluginSettingsModal({
  plugin,
  onClose,
  onSaved,
  onFlash,
}: {
  plugin: PluginConfig;
  onClose: () => void;
  /** Called after a successful save, before `onClose`. */
  onSaved?: () => void;
  onFlash: (flash: Flash) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const fields = useMemo(
    () => plugin.settings_schema.filter(isMap) as Record<string, unknown>[],
    [plugin.settings_schema],
  );
  const subscribedEvents = useMemo(
    () => asStringList(asMap(plugin.capabilities)["events:subscribe"]),
    [plugin.capabilities],
  );

  const [values, setValues] = useState<Record<string, string | string[]>>(() => {
    const initial: Record<string, string | string[]> = {};
    const current = asMap(plugin.settings);
    for (const field of fields) {
      const key = typeof field.key === "string" ? field.key : "";
      if (!key) {
        continue;
      }
      if (field.type === "secret") {
        continue;
      }
      if (field.type === "events") {
        initial[key] = selectedEvents(plugin, field);
        continue;
      }
      const value = current[key];
      initial[key] = value === undefined || value === null ? "" : String(value);
    }
    return initial;
  });

  const [attempted, setAttempted] = useState(false);

  const capabilities = asMap(plugin.capabilities);
  const pageWrites =
    Object.hasOwn(capabilities, "surfaces:write") && Object.hasOwn(capabilities, "surfaces:page");
  const [ceilings, setCeilings] = useState<Record<string, string>>(() => ({
    ...DEFAULT_CEILINGS,
    ...Object.fromEntries(
      Object.entries(asMap(plugin.role_ceilings)).filter(
        (entry): entry is [string, string] => typeof entry[1] === "string",
      ),
    ),
  }));

  const saveSettings = useMutation({
    mutationFn: (settings: Record<string, unknown>) => updateSettings(plugin.slug, settings),
    onSuccess: () => {
      onFlash({ kind: "info", text: t("%{name} settings saved.", { name: plugin.name }) });
      void queryClient.invalidateQueries({ queryKey: pluginsKeys.installed });
      onSaved?.();
      onClose();
    },
    onError: (err) => {
      onFlash({ kind: "error", text: errorText(err, t("An error occurred")) });
    },
  });

  const saveCeilings = useMutation({
    mutationFn: () => putCeilings(plugin.slug, ceilings),
    onSuccess: () => {
      onFlash({ kind: "info", text: t("Permissions saved.") });
      void queryClient.invalidateQueries({ queryKey: pluginsKeys.installed });
    },
    onError: () => {
      onFlash({ kind: "error", text: t("Could not save permissions.") });
    },
  });

  const submitSettings = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const missing = fields.find(
      (field) => visibleField(field, values) && missingValue(plugin, field, values),
    );
    if (missing) {
      setAttempted(true);
      const field = document.getElementById(`settings-field-${String(missing.key)}`);
      field?.querySelector<HTMLElement>("input, select, textarea")?.focus();
      return;
    }
    const settings: Record<string, unknown> = {};
    for (const field of fields) {
      if (!visibleField(field, values)) {
        continue;
      }
      const key = typeof field.key === "string" ? field.key : "";
      if (!key || plugin.env_keys.includes(key)) {
        continue;
      }
      const value = values[key];
      if (value === undefined) {
        continue;
      }
      if (field.type === "events") {
        const selected = Array.isArray(value) ? value : [];
        settings[key] = subscribedEvents.filter((item) => selected.includes(item));
        continue;
      }
      if (field.type === "secret" && value === "") {
        continue;
      }
      settings[key] = value;
    }
    saveSettings.mutate(settings);
  };

  const renderField = (field: Record<string, unknown>) => {
    const key = typeof field.key === "string" ? field.key : "";
    const type = typeof field.type === "string" ? field.type : "string";
    const label = fieldLabel(field);
    const inputId = `setting-${key}`;
    const required = field.required === true;
    const missing = attempted && missingValue(plugin, field, values);
    const labelText = required ? `${label} *` : label;
    const inputProps = {
      id: inputId,
      "aria-required": required || undefined,
      "aria-invalid": missing || undefined,
      "aria-describedby": missing ? `${inputId}-error` : undefined,
    };

    if (type === "events") {
      const selected = Array.isArray(values[key]) ? (values[key] as string[]) : [];
      return (
        // biome-ignore lint/a11y/useSemanticElements: daisyUI's fieldset class sets the layout; the setting may sit in a real one
        <div
          key={key}
          className="fieldset"
          id={`settings-field-${key}`}
          role="group"
          aria-labelledby={`${inputId}-label`}
          aria-describedby={missing ? `${inputId}-error` : undefined}
        >
          <span className="label" id={`${inputId}-label`}>
            {labelText}
          </span>
          <div className="filter flex-wrap gap-y-1">
            {subscribedEvents.map((event) => (
              <input
                key={event}
                id={`setting-${key}-${event.replaceAll(".", "-")}`}
                type="checkbox"
                className="btn btn-sm"
                value={event}
                aria-label={eventTypeTitle(event)}
                aria-invalid={missing || undefined}
                checked={selected.includes(event)}
                onChange={(e) => {
                  const next = e.target.checked
                    ? [...selected, event]
                    : selected.filter((item) => item !== event);
                  setValues((current) => ({ ...current, [key]: next }));
                }}
              />
            ))}
          </div>
          <FieldNotes id={inputId} hint={hintOf(field)} missing={missing} />
        </div>
      );
    }

    const value = typeof values[key] === "string" ? (values[key] as string) : "";
    const hint = type === "url" ? urlHint(t, field) : hintOf(field);
    const labelEl = (
      <label className="label" htmlFor={inputId}>
        <span className="label-text">{labelText}</span>
      </label>
    );

    if (type === "enum") {
      const options = Array.isArray(field.options)
        ? field.options.filter((option): option is string => typeof option === "string")
        : [];
      return (
        <div key={key} className="space-y-1" id={`settings-field-${key}`}>
          {labelEl}
          <select
            {...inputProps}
            className="select select-bordered w-full"
            value={value}
            onChange={(e) => setValues((current) => ({ ...current, [key]: e.target.value }))}
          >
            {value === "" && !options.includes("") && <option value="">{t("Choose…")}</option>}
            {options.map((option) => (
              <option key={option} value={option}>
                {option}
              </option>
            ))}
          </select>
          <FieldNotes id={inputId} hint={hint} missing={missing} />
        </div>
      );
    }

    if (type === "text") {
      return (
        <div key={key} className="space-y-1" id={`settings-field-${key}`}>
          {labelEl}
          <textarea
            {...inputProps}
            className="textarea textarea-bordered w-full"
            value={value}
            onChange={(e) => setValues((current) => ({ ...current, [key]: e.target.value }))}
          />
          <FieldNotes id={inputId} hint={hint} missing={missing} />
        </div>
      );
    }

    return (
      <div key={key} className="space-y-1" id={`settings-field-${key}`}>
        {labelEl}
        <input
          {...inputProps}
          type={type === "secret" ? "password" : type === "url" ? "url" : "text"}
          autoComplete={type === "secret" ? "off" : undefined}
          placeholder={type === "secret" ? "••••••••" : undefined}
          className="input input-bordered w-full"
          value={value}
          onChange={(e) => setValues((current) => ({ ...current, [key]: e.target.value }))}
        />
        <FieldNotes id={inputId} hint={hint} missing={missing} />
      </div>
    );
  };

  return (
    <Modal
      id="plugin-settings-modal"
      icon="hero-cog-6-tooth"
      title={t("%{name} settings", { name: plugin.name })}
      onClose={onClose}
    >
      {fields.length > 0 && (
        <form id="plugin-settings-form" onSubmit={submitSettings}>
          <div className="my-4 space-y-3">
            {fields
              .filter((field) => visibleField(field, values))
              .map((field) => {
                const key = typeof field.key === "string" ? field.key : "";
                if (!plugin.env_keys.includes(key)) {
                  return renderField(field);
                }
                return (
                  <fieldset key={key} disabled className="min-w-0 space-y-1">
                    {renderField(field)}
                    <p
                      id={`settings-env-${key}`}
                      className="flex items-center gap-2 text-xs text-base-content/60"
                    >
                      <ConfigSourceBadge source="environment_variable" size="xs" />
                      {t("Set in the environment or config file. Change it there.")}
                    </p>
                  </fieldset>
                );
              })}
          </div>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("Cancel")}
            </button>
            <button type="submit" className="btn btn-primary" disabled={saveSettings.isPending}>
              {t("Save settings")}
            </button>
          </div>
        </form>
      )}

      {pageWrites && (
        <form
          id="plugin-ceilings-form"
          className="mt-4 space-y-2 border-t border-base-300 pt-4"
          onSubmit={(event) => {
            event.preventDefault();
            saveCeilings.mutate();
          }}
        >
          <h4 className="font-medium">{t("What each role may allow without asking")}</h4>
          <div className="grid gap-2 sm:grid-cols-2">
            {CEILING_ROLES.map((role) => (
              <div key={role} className="space-y-1">
                <label className="label" htmlFor={`ceiling-${role}`}>
                  <span className="label-text">{roleLabel(t, role)}</span>
                </label>
                <select
                  id={`ceiling-${role}`}
                  className="select select-bordered select-sm w-full"
                  value={ceilings[role] ?? "none"}
                  onChange={(event) =>
                    setCeilings((current) => ({ ...current, [role]: event.target.value }))
                  }
                >
                  {ceilingOptions(t).map((option) => (
                    <option key={option.value} value={option.value}>
                      {option.label}
                    </option>
                  ))}
                </select>
              </div>
            ))}
          </div>
          <div className="flex justify-end">
            <button
              id="save-ceilings"
              type="submit"
              className="btn btn-sm"
              disabled={saveCeilings.isPending}
            >
              {t("Save permissions")}
            </button>
          </div>
        </form>
      )}
    </Modal>
  );
}
