import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useState } from "react";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import {
  AdminList,
  AdminModal,
  AdminModalActions,
  AdminRow,
  AdminSection,
  ConfigSourceBadge,
  HeroIcon,
  RowAction,
  RowActions,
} from "../accounts/kit";
import { SegmentedControl } from "../downloads/Segmented";
import {
  leakText,
  saveVpn,
  type VpnProvider,
  type VpnSettings,
  vpnKeys,
  vpnSettingsQuery,
  vpnTile,
} from "./vpnApi";

/** `VpnComponents.vpn_section/1`: the built-in VPN's live status and its form. */
export function VpnSection({ onFlash }: { onFlash: (flash: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const query = useQuery(vpnSettingsQuery());
  const [editing, setEditing] = useState(false);
  const vpn = query.data;
  if (!vpn) {
    return null;
  }
  const tile = vpnTile(t, vpn.status);
  const state = tile.detail ? `${tile.value}: ${tile.detail}` : tile.value;
  return (
    <AdminSection id="vpn-settings" title={t("Built-in VPN")} icon="shield-check">
      <AdminList id="vpn-list" isEmpty={false} empty={t("VPN settings are unavailable.")}>
        <AdminRow
          id="vpn-settings-row"
          title={
            <>
              {t("Built-in VPN")}
              <span id="vpn-experimental" className="badge badge-sm badge-warning badge-soft">
                {t("Experimental")}
              </span>
            </>
          }
          descriptor={<span id="vpn-state-value">{vpn.enabled ? state : t("Not configured")}</span>}
          details={
            (vpn.torrent_leak || vpn.proxy_leak || vpn.warnings.length > 0) && (
              <>
                {vpn.torrent_leak && (
                  <span id="vpn-leak-torrent" className="block">
                    {t("Torrent traffic: %{state}", { state: leakText(t, vpn.torrent_leak) })}
                  </span>
                )}
                {vpn.proxy_leak && (
                  <span id="vpn-leak-proxy" className="block">
                    {t("Proxy: %{state}", { state: leakText(t, vpn.proxy_leak) })}
                  </span>
                )}
                {vpn.warnings.length > 0 && (
                  <ul id="vpn-warnings" className="text-warning space-y-1">
                    {vpn.warnings.map((warning) => (
                      <li key={warning} className="flex items-start gap-1">
                        <HeroIcon name="exclamation-triangle" className="size-4 shrink-0 mt-0.5" />
                        <span>{warning}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </>
            )
          }
          actions={
            <RowActions>
              <RowAction
                id="vpn-edit"
                icon="pencil"
                title={t("Edit")}
                onClick={() => setEditing(true)}
              />
            </RowActions>
          }
        />
      </AdminList>
      {editing && (
        <AdminModal
          id="vpn-modal"
          icon="shield-check"
          title={t("Built-in VPN")}
          subtitle={t("Provider and sign-in for the VPN Mydia can route traffic through")}
          onClose={() => setEditing(false)}
        >
          <VpnForm
            vpn={vpn}
            onClose={() => setEditing(false)}
            onSaved={() => {
              setEditing(false);
              onFlash({ kind: "info", text: t("VPN settings saved. Applying them now.") });
              void queryClient.invalidateQueries({ queryKey: vpnKeys.all });
            }}
          />
        </AdminModal>
      )}
    </AdminSection>
  );
}

const COMPOSE_LINES: string = "cap_add: [NET_ADMIN, SYS_ADMIN]\ndevices: [/dev/net/tun]";
const TYPE_LABELS: Record<string, string> = { wireguard: "WireGuard", openvpn: "OpenVPN" };
const INPUT = "w-full input bg-base-200/50 transition-colors duration-150 focus:bg-base-100";

/** The type the form submits: the chosen one when the provider offers it, else the provider's first. */
function effectiveType(provider: VpnProvider | undefined, type: string): string {
  return !provider || provider.types.includes(type) ? type : (provider.types[0] ?? type);
}

/** `VpnFormComponents.vpn_modal/1`. */
function VpnForm({
  vpn,
  onClose,
  onSaved,
}: {
  vpn: VpnSettings;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  // What the form opened with: a live status update must not move it.
  const [initial] = useState(vpn);
  const fields = Object.fromEntries(initial.fields.map((f) => [f.name, f]));
  const [values, setValues] = useState<Record<string, string>>(() =>
    Object.fromEntries(initial.fields.map((f) => [f.name, f.value])),
  );
  const [replacing, setReplacing] = useState<string[]>([]);
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [confirmOff, setConfirmOff] = useState(false);

  const provider = initial.providers.find((p) => p.name === values.provider);
  const type = effectiveType(provider, values.type ?? "");
  const on = values.enabled === "true";
  const blocked = initial.missing.length > 0;
  const locked = (name: string) => fields[name]?.source === "environment_variable";

  const set = (name: string, value: string) => {
    setValues((current) => ({ ...current, [name]: value }));
    setErrors(({ [name]: _, ...rest }) => rest);
    setConfirmOff(false);
  };

  const save = useMutation({
    mutationFn: () =>
      saveVpn(
        {
          ...values,
          type,
          // A value saved for the previous provider would refuse the save over a
          // field the form no longer shows.
          port_forwarding: provider?.port_forwarding ? (values.port_forwarding ?? "") : "false",
        },
        confirmOff,
      ),
    onSuccess: (result) => {
      setErrors(result.errors);
      setConfirmOff(result.confirm_off);
      if (result.saved) {
        onSaved();
      }
    },
    onError: () => setConfirmOff(false),
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    save.mutate();
  };

  const row = (name: string, label: string, body: ReactNode, hint?: ReactNode, target = true) => (
    <fieldset className="fieldset">
      <legend className="fieldset-legend flex-wrap gap-2">
        {target ? <label htmlFor={`vpn-field-${name}`}>{label}</label> : <span>{label}</span>}
        <span
          id={`vpn-source-${name}`}
          title={
            locked(name)
              ? t("Set by %{variable}; change it in the container environment.", {
                  variable: fields[name]?.env_var ?? "",
                })
              : undefined
          }
        >
          <ConfigSourceBadge
            source={
              fields[name]?.source === "standard_env"
                ? "default"
                : (fields[name]?.source ?? "default")
            }
            size="xs"
          />
        </span>
        {locked(name) && (
          <span className="text-xs font-normal opacity-60 font-mono break-all">
            {fields[name]?.env_var}
          </span>
        )}
      </legend>
      {body}
      {errors[name] && (
        <p className="mt-1.5 flex gap-2 items-center text-sm text-error">
          <HeroIcon name="exclamation-circle" className="size-5" />
          {serverText(errors[name])}
        </p>
      )}
      {hint && (
        <p id={`vpn-hint-${name}`} className="label whitespace-normal">
          {hint}
        </p>
      )}
    </fieldset>
  );
  const input = (name: string, extra: { type?: string; placeholder?: string; auto?: string }) => (
    <input
      id={`vpn-field-${name}`}
      name={`vpn[${name}]`}
      type={extra.type ?? "text"}
      placeholder={extra.placeholder}
      autoComplete={extra.auto}
      className={`${INPUT}${errors[name] ? " input-error" : ""}`}
      value={values[name] ?? ""}
      disabled={locked(name)}
      onChange={(e) => set(name, e.target.value)}
    />
  );
  const text = (name: string, label: string, extra: { placeholder?: string; auto?: string } = {}) =>
    row(name, label, input(name, extra));
  const toggle = (name: string, label: string, disabled: boolean) => (
    <label className="label cursor-pointer justify-start gap-3">
      <input
        id={`vpn-field-${name}`}
        type="checkbox"
        className="toggle toggle-primary"
        checked={values[name] === "true"}
        disabled={disabled}
        onChange={(e) => set(name, String(e.target.checked))}
      />
      <span>{label}</span>
    </label>
  );
  const secret = (name: string, label: string) => {
    if (locked(name)) {
      const body = <p className="text-sm text-base-content/70">{t("Set in the environment")}</p>;
      return row(name, label, body, undefined, false);
    }
    if (fields[name]?.saved && !replacing.includes(name)) {
      return row(
        name,
        label,
        <div className="flex items-center gap-2">
          <span className="badge badge-success badge-soft gap-1">
            <HeroIcon name="lock-closed" className="size-3" /> {t("Saved")}
          </span>
          <button
            id={`vpn-secret-replace-${name}`}
            type="button"
            className="btn btn-sm border-base-content/20"
            onClick={() => setReplacing([...replacing, name])}
          >
            {t("Replace")}
          </button>
        </div>,
        undefined,
        false,
      );
    }
    return row(name, label, input(name, { type: "password", auto: "new-password" }));
  };
  const extraEnv = provider?.extra_env[type] ?? [];

  return (
    <form id="vpn-settings-form" className="space-y-4" onSubmit={submit} noValidate>
      {save.isError && (
        <div role="alert" className="alert alert-error alert-soft">
          <HeroIcon name="exclamation-circle" className="size-5 shrink-0" />
          <span className="text-sm">
            {t("The settings could not be saved. Nothing was changed.")}
          </span>
        </div>
      )}

      {blocked && <SetupCard missing={initial.missing} />}

      {row(
        "enabled",
        t("Use the VPN"),
        // Missing capabilities only stop the VPN being turned on; it can always be turned off.
        toggle("enabled", t("Run the built-in VPN"), locked("enabled") || (blocked && !on)),
        t(
          "Torrents and the outbound proxy can then go through it. Choose what uses it in the built-in client's settings and the outbound proxy row.",
        ),
      )}

      {row(
        "provider",
        t("Provider"),
        <select
          id="vpn-field-provider"
          name="vpn[provider]"
          className={`w-full select bg-base-200/50 transition-colors duration-150 focus:bg-base-100${errors.provider ? " select-error" : ""}`}
          value={values.provider}
          disabled={locked("provider")}
          onChange={(e) => set("provider", e.target.value)}
        >
          <option value="">{t("Choose a provider")}</option>
          {initial.providers.map((p) => (
            <option key={p.name} value={p.name}>
              {p.label}
            </option>
          ))}
        </select>,
      )}

      {provider ? (
        <>
          {(provider.types.length > 1 || errors.type) &&
            row(
              "type",
              t("VPN type"),
              locked("type") ? (
                <p className="text-sm">{TYPE_LABELS[type] ?? type}</p>
              ) : (
                <SegmentedControl
                  id="vpn-type"
                  value={type}
                  label={t("VPN type")}
                  options={provider.types.map((value) => ({
                    id: `vpn-type-${value}`,
                    value,
                    label: TYPE_LABELS[value] ?? value,
                  }))}
                  onSelect={(value) => set("type", value)}
                />
              ),
              undefined,
              false,
            )}
          {type === "wireguard" ? (
            <>
              {secret("wireguard_private_key", t("WireGuard private key"))}
              {text("wireguard_addresses", t("WireGuard addresses"), {
                placeholder: "10.64.0.2/32",
              })}
            </>
          ) : (
            <div className="grid grid-cols-1 sm:grid-cols-2 gap-4">
              {text("openvpn_user", t("OpenVPN username"), { auto: "off" })}
              {secret("openvpn_password", t("OpenVPN password"))}
            </div>
          )}
          {extraEnv.length > 0 && (
            <div
              id="vpn-extra-env"
              role="note"
              className="alert alert-info alert-soft text-sm items-start"
            >
              <HeroIcon name="information-circle" className="size-5 shrink-0" />
              <div className="min-w-0 space-y-1">
                <p>
                  {t(
                    "%{provider} also needs these variables, which must be set in the container environment:",
                    { provider: provider.label },
                  )}
                </p>
                <ul className="flex flex-wrap gap-2">
                  {extraEnv.map((name) => (
                    <li key={name}>
                      <code className="font-mono text-xs break-all">{name}</code>
                    </li>
                  ))}
                </ul>
              </div>
            </div>
          )}
        </>
      ) : (
        <p className="text-sm text-base-content/60">
          {t("Choose a provider to see its sign-in fields.")}
        </p>
      )}

      <fieldset
        id="vpn-server-location"
        className="fieldset bg-base-200 border border-base-300 rounded-box p-4"
      >
        <legend className="fieldset-legend">{t("Server location")}</legend>
        <div className="grid grid-cols-1 sm:grid-cols-2 gap-x-4">
          {text("server_countries", t("Server countries"))}
          {text("server_regions", t("Server regions"))}
          {text("server_cities", t("Server cities"))}
          {text("server_hostnames", t("Server hostnames"))}
        </div>
        <p className="label">{t("Comma-separated. Leave blank to let the provider choose.")}</p>
      </fieldset>

      {provider?.port_forwarding &&
        row(
          "port_forwarding",
          t("Port forwarding"),
          toggle(
            "port_forwarding",
            t("Ask the provider for a forwarded port"),
            locked("port_forwarding"),
          ),
        )}

      {initial.env_names.length > 0 && (
        <fieldset className="fieldset bg-base-200 border border-base-300 rounded-box p-4">
          <legend className="fieldset-legend">{t("Also set from environment")}</legend>
          <ul id="vpn-env-names" className="flex flex-wrap gap-2">
            {initial.env_names.map((name) => (
              <li key={name}>
                <code className="badge badge-sm badge-outline font-mono">{name}</code>
              </li>
            ))}
          </ul>
        </fieldset>
      )}

      {confirmOff && (
        <div id="vpn-confirm-off" role="alert" className="alert alert-warning items-start">
          <HeroIcon name="exclamation-triangle" className="size-5 shrink-0" />
          <p className="text-sm">
            {t(
              "Torrents will connect from this server's own address. Requests that use the built-in VPN as their proxy will be refused until you change the proxy target. Save again to turn the VPN off.",
            )}
          </p>
        </div>
      )}

      <AdminModalActions>
        <button id="vpn-settings-cancel" type="button" className="btn" onClick={onClose}>
          {t("Cancel")}
        </button>
        <button
          id="vpn-settings-save"
          type="submit"
          className={`btn ${confirmOff ? "btn-warning" : "btn-primary"}`}
          disabled={save.isPending}
        >
          {save.isPending ? t("Saving...") : confirmOff ? t("Turn VPN off and save") : t("Save")}
        </button>
      </AdminModalActions>
    </form>
  );
}

/** `VpnFormComponents.vpn_setup_card/1`: what the container still has to grant the VPN. */
function SetupCard({ missing }: { missing: string[] }) {
  const t = useT();
  const texts: Record<string, string> = {
    net_admin: t("Missing: NET_ADMIN capability"),
    tun: t("Missing: TUN device"),
    sys_admin: t("Missing: SYS_ADMIN capability"),
    pasta: t("Missing: pasta"),
    vpn_exec: t(
      "The VPN helper cannot enter the VPN namespace: remove no-new-privileges from the security options, and with cap_drop: ALL and a custom PUID or PGID, add SETFCAP",
    ),
    mydia_uid: t("Mydia runs as root (PUID=0): set PUID to a non-root user"),
  };
  return (
    <div id="vpn-setup-card" role="alert" className="alert alert-warning items-start">
      <HeroIcon name="wrench-screwdriver" className="size-5 shrink-0 mt-0.5" />
      <div className="min-w-0 space-y-2">
        <p className="font-semibold">{t("The container needs a few settings first")}</p>
        <p className="text-sm">
          {t(
            "Add these lines to the Mydia service in your compose file, then recreate the container. The VPN can be switched on once they are in place.",
          )}
        </p>
        <ul className="text-sm list-disc ms-5">
          {missing.map((key) => (
            <li key={key}>{texts[key] ?? key}</li>
          ))}
        </ul>
        <pre className="text-xs bg-base-100 text-base-content rounded-box p-3 whitespace-pre-wrap break-all">
          {COMPOSE_LINES}
        </pre>
      </div>
    </div>
  );
}
