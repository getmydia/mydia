import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { ApiFailure, check } from "../accounts/adminUi";
import { AdminModal, AdminModalActions } from "./AdminList";
import { HeroIcon } from "./heroIcons";
import { SegmentedControl } from "./Segmented";

type OffReason = components["schemas"]["OffReason"];
type SettingRow = components["schemas"]["SettingRow"];

const GENERAL_KEY = ["admin", "settings"] as const;

export function builtInQuery() {
  return {
    queryKey: ["downloads", "built-in"] as const,
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/downloads/built-in");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load the built-in client");
      }
      return data.data;
    },
  };
}

function generalQuery() {
  return {
    queryKey: GENERAL_KEY,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/settings/general");
      if (error || !data) {
        throw new Error("could not load settings", { cause: error });
      }
      return data;
    },
  };
}

function offReasonLabel(t: ReturnType<typeof useT>, reason: OffReason | null | undefined): string {
  switch (reason) {
    case "automatic":
      return t("Off: another download client is configured.");
    case "rqbit_missing":
      return t("Off: rqbit is not installed on this system, so the built-in client cannot run.");
    case "env":
      return t("Off: turned off by MYDIA_TORRENT_ENABLED.");
    case "ui":
      return t("Off: turned off in these settings.");
    case "name_taken":
      return 'Another download client is named "Built-in", a name reserved for the built-in torrent client, so the built-in client was not enabled. Rename that client (Admin, Download Clients, or its DOWNLOAD_CLIENT_<N>_NAME), then save the built-in client\'s settings again.';
    default:
      return t("Off.");
  }
}

/** `BuiltInComponents.built_in_panel/1`: the card above the client list. */
export function BuiltInPanel() {
  const t = useT();
  const queryClient = useQueryClient();
  const panel = useQuery(builtInQuery());
  const [configuring, setConfiguring] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const enable = useMutation({
    mutationFn: async () => {
      const { error: err, response } = await api.PUT("/api/v1/settings/general/{key}", {
        params: { path: { key: "built_in_torrent.enabled" } },
        body: { value: "true" },
      });
      check(response.ok, err);
    },
    onSuccess: () => {
      setError(null);
      void queryClient.invalidateQueries({ queryKey: ["downloads", "built-in"] });
      void queryClient.invalidateQueries({ queryKey: GENERAL_KEY });
    },
    onError: () =>
      setError(
        t(
          "The built-in torrent client could not be turned on. Open Configure to check its settings.",
        ),
      ),
  });

  if (!panel.data) {
    return null;
  }
  const { running, off_reason: offReason, enable_locked: enableLocked } = panel.data;

  return (
    <>
      <div id="built-in-torrent" className="card bg-base-200 border border-base-300 mb-4">
        <div className="card-body gap-4 p-4">
          <div className="flex flex-wrap items-center gap-3">
            <div className="rounded-box bg-primary/10 text-primary p-2 shrink-0">
              <HeroIcon name="arrow-down-tray" className="size-5 block" />
            </div>
            <h3 className="font-semibold">{t("Built-in torrent client")}</h3>
            <span id="built-in-state-badge" className="badge badge-sm badge-soft gap-1.5">
              <span aria-hidden="true" className="status status-xs" />
              {running ? t("Unknown") : t("Off")}
            </span>
            <div className="flex items-center gap-2 ml-auto">
              {/* Elixir hides Enable when enabled comes from the environment; this port's
                  backend reports `enable_locked` because it cannot start the managed engine,
                  so the control is omitted rather than looking like it works. */}
              {!running && !enableLocked && (
                <button
                  id="built-in-enable"
                  type="button"
                  className="btn btn-sm btn-primary"
                  disabled={enable.isPending}
                  onClick={() => enable.mutate()}
                >
                  <HeroIcon name="power" className="size-4" /> {t("Enable")}
                </button>
              )}
              <button
                id="built-in-configure"
                type="button"
                className="btn btn-sm border-base-content/20"
                onClick={() => setConfiguring(true)}
              >
                <HeroIcon name="cog-6-tooth" className="size-4" /> {t("Configure")}
              </button>
            </div>
          </div>
          {error && (
            <div role="alert" className="alert alert-error alert-soft">
              <HeroIcon name="exclamation-circle" className="size-5 shrink-0" />
              <span className="text-sm">{error}</span>
            </div>
          )}
          {!running && (
            <div id="built-in-off-reason" role="status" className="alert alert-soft">
              <HeroIcon name="information-circle" className="size-5 shrink-0" />
              <span className="text-sm">{offReasonLabel(t, offReason)}</span>
            </div>
          )}
        </div>
      </div>
      {configuring && <BuiltInSettingsModal onClose={() => setConfiguring(false)} />}
    </>
  );
}

const FIELDS = [
  "enabled",
  "download_path",
  "min_free_space_gb",
  "priority",
  "listen_port",
  "download_limit_kib",
  "upload_limit_kib",
  "seed_ratio",
  "seed_time",
  "seed_goal_action",
  "state_path",
  "api_port",
] as const;
type Field = (typeof FIELDS)[number];

const ENV_VARS: Record<Field, string> = {
  enabled: "MYDIA_TORRENT_ENABLED",
  download_path: "MYDIA_TORRENT_DOWNLOAD_PATH",
  min_free_space_gb: "MYDIA_TORRENT_MIN_FREE_SPACE_GB",
  priority: "MYDIA_TORRENT_PRIORITY",
  listen_port: "MYDIA_TORRENT_PORT",
  download_limit_kib: "MYDIA_TORRENT_DOWNLOAD_LIMIT",
  upload_limit_kib: "MYDIA_TORRENT_UPLOAD_LIMIT",
  seed_ratio: "MYDIA_TORRENT_SEED_RATIO",
  seed_time: "MYDIA_TORRENT_SEED_TIME",
  seed_goal_action: "MYDIA_TORRENT_SEED_GOAL_ACTION",
  state_path: "MYDIA_TORRENT_STATE_PATH",
  api_port: "MYDIA_TORRENT_API_PORT",
};

const keyOf = (field: Field) => `built_in_torrent.${field}`;
const show = (value: unknown) => (value === null || value === undefined ? "" : String(value));

function sourceBadge(source: SettingRow["source"] | undefined, t: ReturnType<typeof useT>) {
  switch (source) {
    case "environment_variable":
      return <span className="badge badge-xs badge-info">ENV</span>;
    case "database":
      return <span className="badge badge-xs badge-primary">DB</span>;
    case "yaml":
      return <span className="badge badge-xs badge-secondary">YAML</span>;
    default:
      return <span className="badge badge-xs badge-ghost">{t("Default")}</span>;
  }
}

/** `BuiltInFormComponents.built_in_settings_modal/1`. */
function BuiltInSettingsModal({ onClose }: { onClose: () => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const general = useQuery(generalQuery());
  const rows = new Map<string, SettingRow>();
  for (const category of general.data?.categories ?? []) {
    for (const row of category.rows) {
      rows.set(row.key, row);
    }
  }
  return (
    <AdminModal
      id="built-in-settings-modal"
      icon="arrow-down-tray"
      title={t("Built-in torrent client")}
      subtitle={t("Torrent engine settings")}
      onClose={onClose}
    >
      {general.data ? (
        <BuiltInSettingsForm
          rows={rows}
          onClose={onClose}
          onSaved={() => {
            void queryClient.invalidateQueries({ queryKey: GENERAL_KEY });
            void queryClient.invalidateQueries({ queryKey: ["downloads", "built-in"] });
            onClose();
          }}
        />
      ) : general.isError ? (
        <div role="alert" className="alert alert-error">
          <span>{t("Failed to load settings")}</span>
        </div>
      ) : (
        <p className="text-base-content/60">{t("Loading…")}</p>
      )}
    </AdminModal>
  );
}

function BuiltInSettingsForm({
  rows,
  onClose,
  onSaved,
}: {
  rows: Map<string, SettingRow>;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const initial = (field: Field): string => {
    const row = rows.get(keyOf(field));
    if (field === "enabled") {
      return row?.value === true || row?.value === "true"
        ? "true"
        : row?.value === false || row?.value === "false"
          ? "false"
          : "automatic";
    }
    return show(row?.value);
  };
  const [values, setValues] = useState<Record<Field, string>>(
    () => Object.fromEntries(FIELDS.map((f) => [f, initial(f)])) as Record<Field, string>,
  );
  const [errors, setErrors] = useState<Partial<Record<Field, string>>>({});
  const set = (field: Field, value: string) => setValues((v) => ({ ...v, [field]: value }));
  const source = (field: Field) => rows.get(keyOf(field))?.source;
  const locked = (field: Field) => source(field) === "environment_variable";

  const validate = (): Partial<Record<Field, string>> => {
    const out: Partial<Record<Field, string>> = {};
    const number = (field: Field, min: number, max?: number) => {
      const raw = values[field].trim();
      if (raw === "" || locked(field)) {
        return;
      }
      const n = Number(raw);
      if (!Number.isInteger(n)) {
        out[field] = t("is invalid");
      } else if (n < min) {
        out[field] = t("must be greater than or equal to %{number}", { number: min });
      } else if (max !== undefined && n > max) {
        out[field] = t("must be less than or equal to %{number}", { number: max });
      }
    };
    number("listen_port", 1, 65535);
    number("api_port", 1, 65535);
    number("min_free_space_gb", 0);
    number("priority", 1);
    number("seed_time", 0);
    number("download_limit_kib", 16);
    number("upload_limit_kib", 16);
    const ratio = values.seed_ratio.trim();
    if (
      ratio !== "" &&
      !locked("seed_ratio") &&
      (!Number.isFinite(Number(ratio)) || Number(ratio) < 0)
    ) {
      out.seed_ratio = t("must be greater than or equal to %{number}", { number: 0 });
    }
    return out;
  };

  const save = useMutation({
    mutationFn: async () => {
      for (const field of FIELDS) {
        if (locked(field)) {
          continue;
        }
        const next = values[field].trim();
        if (next === initial(field)) {
          continue;
        }
        const value = field === "enabled" && next === "automatic" ? "" : next;
        const { error, response } = await api.PUT("/api/v1/settings/general/{key}", {
          params: { path: { key: keyOf(field) } },
          body: { value },
        });
        check(response.ok, error);
      }
    },
    onSuccess: onSaved,
    onError: (e) =>
      setErrors({
        enabled: e instanceof ApiFailure && e.message ? e.message : t("Invalid setting value"),
      }),
  });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    const found = validate();
    setErrors(found);
    if (Object.keys(found).length === 0) {
      save.mutate();
    }
  };

  const fieldRow = (field: Field, label: string, body: React.ReactNode, hint?: string) => (
    <fieldset className="fieldset">
      <legend className="fieldset-legend flex-wrap gap-2">
        <label htmlFor={`built-in-field-${field}`}>{label}</label>
        <span
          id={`built-in-source-${field}`}
          title={
            locked(field)
              ? t("Set by %{variable}; change it in the container environment.", {
                  variable: ENV_VARS[field],
                })
              : undefined
          }
        >
          {sourceBadge(source(field), t)}
        </span>
        {locked(field) && (
          <span className="text-xs font-normal opacity-60 font-mono break-all">
            {ENV_VARS[field]}
          </span>
        )}
      </legend>
      {body}
      {errors[field] && <p className="mt-1.5 text-sm text-error">{errors[field]}</p>}
      {hint && (
        <p id={`built-in-hint-${field}`} className="label whitespace-normal">
          {hint}
        </p>
      )}
    </fieldset>
  );

  const textField = (
    field: Field,
    label: string,
    opts: {
      type?: string;
      min?: string;
      placeholder?: string;
      hint?: string;
      inputMode?: "decimal";
    } = {},
  ) =>
    fieldRow(
      field,
      label,
      <input
        id={`built-in-field-${field}`}
        name={field}
        type={opts.type ?? "text"}
        min={opts.min}
        inputMode={opts.inputMode}
        placeholder={opts.placeholder}
        className="w-full input bg-base-200/50 transition-colors duration-150 focus:bg-base-100"
        value={values[field]}
        disabled={locked(field)}
        onChange={(e) => set(field, e.target.value)}
      />,
      opts.hint,
    );

  const choice = (field: Field, label: string, options: { value: string; label: string }[]) =>
    locked(field) ? (
      <p className="text-sm">
        {options.find((o) => o.value === values[field])?.label ?? values[field]}
      </p>
    ) : (
      <SegmentedControl
        id={`built-in-${field}`}
        value={values[field]}
        label={label}
        options={options.map((o) => ({ ...o, id: `built-in-${field}-${o.value}` }))}
        onSelect={(v) => set(field, v)}
      />
    );

  return (
    <form id="built-in-settings-form" className="space-y-5" onSubmit={submit} noValidate>
      <section id="built-in-section-torrent" className="space-y-4">
        {fieldRow(
          "enabled",
          t("Run the built-in client"),
          choice("enabled", t("Run the built-in client"), [
            { value: "automatic", label: t("Automatic") },
            { value: "true", label: t("On") },
            { value: "false", label: t("Off") },
          ]),
          t("Automatic runs it when no other torrent client is configured."),
        )}
        {textField("download_path", t("Download path"), {
          hint: t(
            "A new path applies to new grabs. Torrents already in the session finish in their original folder.",
          ),
        })}
        {textField("min_free_space_gb", t("Keep free (GB)"), {
          type: "number",
          hint: t(
            "Grabs that would leave less than this free are refused, and downloads pause below it. 0 turns this off.",
          ),
        })}
        {textField("priority", t("Priority"), {
          type: "number",
          min: "1",
          hint: t(
            "When several download clients are enabled, grabs go to the one with the lowest number, and the built-in client wins a tie. External clients default to 1, so set this to 1 to make the built-in client the default.",
          ),
        })}
        {textField("listen_port", t("Listen port"), { type: "number" })}
        <div className="grid gap-4 sm:grid-cols-2">
          {textField("download_limit_kib", t("Download limit (KiB/s)"), {
            type: "number",
            min: "16",
            placeholder: t("Unlimited"),
          })}
          {textField("upload_limit_kib", t("Upload limit (KiB/s)"), {
            type: "number",
            min: "16",
            placeholder: t("Unlimited"),
          })}
        </div>

        <fieldset
          id="built-in-seeding"
          className="fieldset bg-base-200 border border-base-300 rounded-box p-4 space-y-2"
        >
          <legend className="fieldset-legend">{t("Seeding")}</legend>
          <p className="text-sm text-base-content/70">
            {t(
              "Torrents keep seeding until a target below is reached. With both blank they seed forever; set a ratio of 0 to stop as soon as the download finishes. A tracker's own minimum always applies on top.",
            )}
          </p>
          {textField("seed_ratio", t("Seed ratio"), {
            inputMode: "decimal",
            placeholder: t("Blank: seed forever"),
          })}
          {textField("seed_time", t("Seed time (minutes)"), {
            type: "number",
            placeholder: t("Blank: seed forever"),
          })}
          {fieldRow(
            "seed_goal_action",
            t("When a target is reached"),
            choice("seed_goal_action", t("When a target is reached"), [
              { value: "pause", label: t("Pause") },
              { value: "remove", label: t("Remove from client") },
            ]),
            t(
              "Remove also applies to imported torrents already in the client, including ones you resumed by hand: those past the target are removed with their files on the next check.",
            ),
          )}
        </fieldset>

        <details
          id="built-in-advanced"
          className="collapse collapse-arrow bg-base-200 border border-base-300"
        >
          <summary className="collapse-title text-sm font-medium">{t("Advanced")}</summary>
          <div className="collapse-content space-y-4">
            {textField("state_path", t("State path"), {
              hint: t(
                "Changing this starts a new, empty torrent session. Torrents in the old session stop being tracked by the engine.",
              ),
            })}
            {textField("api_port", t("API port"), { type: "number" })}
          </div>
        </details>
      </section>

      <AdminModalActions>
        <button id="built-in-settings-cancel" type="button" className="btn" onClick={onClose}>
          {t("Cancel")}
        </button>
        <button
          id="built-in-settings-save"
          type="submit"
          className="btn btn-primary"
          disabled={save.isPending}
        >
          {t("Save")}
        </button>
      </AdminModalActions>
    </form>
  );
}
