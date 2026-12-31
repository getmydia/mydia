import { useMutation } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { type FormEvent, type ReactNode, useState } from "react";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { AdminModal, AdminModalActions } from "./AdminList";
import { type BuiltInConfirm, type BuiltInField, saveBuiltIn } from "./api";
import type { Translate } from "./format";
import { HeroIcon } from "./heroIcons";
import { SegmentedControl } from "./Segmented";

type Field =
  | "enabled"
  | "download_path"
  | "min_free_space_gb"
  | "priority"
  | "listen_port"
  | "through_vpn"
  | "download_limit_kib"
  | "upload_limit_kib"
  | "seed_ratio"
  | "seed_time"
  | "seed_goal_action"
  | "state_path"
  | "api_port";

function sourceBadge(source: BuiltInField["source"] | undefined, t: Translate) {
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

/** `BuiltInFormComponents.built_in_settings_modal/1`; `vpn` is whether the built-in VPN is set up. */
export function BuiltInSettingsModal({
  fields,
  vpn,
  onClose,
  onSaved,
}: {
  fields: BuiltInField[];
  vpn: boolean;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  return (
    <AdminModal
      id="built-in-settings-modal"
      icon="arrow-down-tray"
      title={t("Built-in torrent client")}
      subtitle={t("Torrent engine settings")}
      onClose={onClose}
    >
      <BuiltInSettingsForm fields={fields} vpn={vpn} onClose={onClose} onSaved={onSaved} />
    </AdminModal>
  );
}

function BuiltInSettingsForm({
  fields,
  vpn,
  onClose,
  onSaved,
}: {
  fields: BuiltInField[];
  vpn: boolean;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  // What the form opened with: a live update of the panel must not move the
  // baseline the edits are compared to.
  const [byName] = useState(
    () =>
      Object.fromEntries(fields.map((f) => [f.name, f])) as Partial<Record<Field, BuiltInField>>,
  );
  const [edits, setEdits] = useState<Partial<Record<Field, string>>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [confirm, setConfirm] = useState<BuiltInConfirm | null>(null);
  const [failed, setFailed] = useState(false);
  const locked = (field: Field) => byName[field]?.source === "environment_variable";
  const value = (field: Field) => edits[field] ?? byName[field]?.value ?? "";

  const set = (field: Field, value: string) => {
    setEdits((current) => ({ ...current, [field]: value }));
    setErrors(({ [field]: _, ...rest }) => rest);
    setConfirm(null);
  };

  const save = useMutation({
    mutationFn: () => saveBuiltIn(edits as Record<string, string>, confirm?.kind),
    onSuccess: (result) => {
      setFailed(false);
      setErrors(result.errors);
      setConfirm(result.confirm ?? null);
      if (result.saved) {
        onSaved();
      }
    },
    onError: () => {
      setConfirm(null);
      setFailed(true);
    },
  });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    save.mutate();
  };

  const fieldRow = (field: Field, label: string, body: ReactNode, hint?: ReactNode) => (
    <fieldset className="fieldset">
      <legend className="fieldset-legend flex-wrap gap-2">
        <label htmlFor={`built-in-field-${field}`}>{label}</label>
        <span
          id={`built-in-source-${field}`}
          title={
            locked(field)
              ? t("Set by %{variable}; change it in the container environment.", {
                  variable: byName[field]?.env_var ?? "",
                })
              : undefined
          }
        >
          {sourceBadge(byName[field]?.source, t)}
        </span>
        {locked(field) && (
          <span className="text-xs font-normal opacity-60 font-mono break-all">
            {byName[field]?.env_var}
          </span>
        )}
      </legend>
      {body}
      {errors[field] && <p className="mt-1.5 text-sm text-error">{serverText(errors[field])}</p>}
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
        value={value(field)}
        disabled={locked(field)}
        onChange={(e) => set(field, e.target.value)}
      />,
      opts.hint,
    );

  const choice = (field: Field, label: string, options: { value: string; label: string }[]) =>
    locked(field) ? (
      <p className="text-sm">
        {options.find((o) => o.value === value(field))?.label ?? value(field)}
      </p>
    ) : (
      <SegmentedControl
        id={`built-in-${field}`}
        value={value(field)}
        label={label}
        options={options.map((o) => ({ ...o, id: `built-in-${field}-${o.value}` }))}
        onSelect={(v) => set(field, v)}
      />
    );

  const removes = value("seed_goal_action") === "remove";
  /** What a blank seeding field does, which depends on the `other` one. */
  const blankTarget = (other: Field) => {
    if (value(other).trim() !== "") {
      return t("No limit");
    }
    return removes ? t("Blank: remove right after import") : t("Blank: seed forever");
  };

  return (
    <form id="built-in-settings-form" className="space-y-5" onSubmit={submit} noValidate>
      {failed && (
        <div role="alert" className="alert alert-error alert-soft">
          <HeroIcon name="exclamation-circle" className="size-5 shrink-0" />
          <span className="text-sm">
            {t("The settings could not be saved. Nothing was changed.")}
          </span>
        </div>
      )}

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
        {vpn &&
          fieldRow(
            "through_vpn",
            t("Route torrent traffic through the VPN"),
            <label className="label cursor-pointer justify-start gap-3">
              <input
                id="built-in-through-vpn"
                type="checkbox"
                className="toggle toggle-primary"
                // Torrents use an enabled VPN unless this is turned off.
                checked={value("through_vpn") !== "false"}
                disabled={locked("through_vpn")}
                onChange={(e) => set("through_vpn", String(e.target.checked))}
              />
              <span>{t("Send torrent traffic through the built-in VPN")}</span>
            </label>,
            <>
              {t("The VPN is set up on Admin, Settings.")}{" "}
              <Link
                id="built-in-vpn-link"
                to="/admin/settings"
                hash="vpn-settings-row"
                className="link"
              >
                {t("Open the VPN settings")}
              </Link>
            </>,
          )}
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
          {fieldRow(
            "seed_goal_action",
            t("When seeding ends"),
            choice("seed_goal_action", t("When seeding ends"), [
              { value: "pause", label: t("Pause") },
              { value: "remove", label: t("Remove from client") },
            ]),
            removes &&
              t(
                "Deletes the download and its files, also for torrents already imported. Your library keeps its copy.",
              ),
          )}
          {textField("seed_ratio", t("Seed ratio"), {
            inputMode: "decimal",
            placeholder: blankTarget("seed_time"),
          })}
          {textField("seed_time", t("Seed time (minutes)"), {
            type: "number",
            placeholder: blankTarget("seed_ratio"),
            hint: t(
              "Seeding ends at whichever comes first, but never before the tracker allows it.",
            ),
          })}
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

      {confirm && <Confirmation confirm={confirm} />}

      <AdminModalActions>
        <button id="built-in-settings-cancel" type="button" className="btn" onClick={onClose}>
          {t("Cancel")}
        </button>
        <button
          id="built-in-settings-save"
          type="submit"
          className={`btn ${confirm ? "btn-warning" : "btn-primary"}`}
          disabled={save.isPending}
        >
          {save.isPending ? t("Saving...") : saveLabel(t, confirm)}
        </button>
      </AdminModalActions>
    </form>
  );
}

function saveLabel(t: Translate, confirm: BuiltInConfirm | null): string {
  switch (confirm?.kind) {
    case "disable":
      return t("Turn off and save");
    case "through_vpn_off":
      return t("Stop routing through the VPN and save");
    default:
      return t("Save");
  }
}

function Confirmation({ confirm }: { confirm: BuiltInConfirm }) {
  const t = useT();
  const disable = confirm.kind === "disable";
  return (
    <div
      id={disable ? "built-in-confirm-disable" : "built-in-confirm-through-vpn-off"}
      role="alert"
      className="alert alert-warning items-start"
    >
      <HeroIcon name="exclamation-triangle" className="size-5 shrink-0" />
      <p className="text-sm">
        {disable
          ? t.nt(
              "Turning the built-in client off stops %{count} download that is still in progress. Save again to turn it off.",
              "Turning the built-in client off stops %{count} downloads that are still in progress. Save again to turn it off.",
              confirm.count,
              { count: confirm.count },
            )
          : t(
              "Torrents will connect without the VPN, from this server's own address, and the VPN and the torrent client restart. Save again to stop routing torrents through the VPN.",
            )}
      </p>
    </div>
  );
}
