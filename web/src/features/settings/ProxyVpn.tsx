import { type FormEvent, useState } from "react";
import { useT } from "../../i18n";
import {
  AdminList,
  AdminModal,
  AdminModalActions,
  AdminRow,
  AdminSection,
  ConfigSourceBadge,
  Field,
  RowAction,
  RowActions,
  SelectField,
} from "../accounts/kit";
import { type Row, type Save, SettingControl, show } from "./controls";

type Rows = Record<string, Row | undefined>;

/** `Mydia.Net.Proxy` masks the password of the URL it shows: `http://user:****@host:3128`. */
const mask = (url: string) => url.replace(/(\/\/[^/:@]+:)[^@/]*@/, "$1****@");

const CATEGORIES = [
  ["indexers", "Indexers"],
  ["metadata", "Metadata"],
  ["other", "Other"],
] as const;

/** `ProxyComponents.proxy_section/1` and its edit modal. */
export function ProxySection({ rows, onSave }: { rows: Rows; onSave: Save }) {
  const t = useT();
  const [editing, setEditing] = useState(false);
  const urlRow = rows["proxy.url"];
  const bypassRow = rows["proxy.bypass"];
  const targetRow = rows["proxy.target"];
  if (!urlRow) return null;
  const url = show(urlRow.value);
  const bypass = show(bypassRow?.value);
  const vpn = show(targetRow?.value) === "vpn";
  const labels = CATEGORIES.filter(([key]) => rows[`proxy.${key}`]?.value !== false).map(
    ([key, label]) =>
      ({ indexers: t("Indexers"), metadata: t("Metadata"), other: t("Other") })[key] ?? label,
  );
  const configured = url !== "" || vpn;

  return (
    <AdminSection id="proxy-settings" title={t("Outbound proxy")} icon="globe-alt">
      <AdminList id="proxy-list" isEmpty={false} empty={t("Proxy settings are unavailable.")}>
        <AdminRow
          id="proxy-row"
          title={
            <>
              {t("HTTP proxy")}
              <span id="proxy-source">
                <ConfigSourceBadge source={urlRow.source} />
              </span>
            </>
          }
          descriptor={
            vpn ? (
              <span id="proxy-url-value">{t("Built-in VPN")}</span>
            ) : url !== "" ? (
              <span id="proxy-url-value" className="font-mono">
                {mask(url)}
              </span>
            ) : (
              <span id="proxy-url-value">{t("Not configured: requests go direct")}</span>
            )
          }
          details={
            <>
              <span id="proxy-categories-value" className="block">
                {t("Used for: %{categories}", {
                  categories: labels.length > 0 ? labels.join(", ") : t("nothing"),
                })}
              </span>
              <span id="proxy-bypass-value">
                {t("Bypass: %{hosts}", {
                  hosts:
                    bypass !== ""
                      ? bypass
                      : t("none (local and private addresses always go direct)"),
                })}
              </span>
            </>
          }
          actions={
            <RowActions>
              {/* SIMPLIFIED(settings): there is no proxy test endpoint yet, so the action stays disabled; a full port
                  sends a request to the metadata relay through the proxy and shows its status and time. */}
              <RowAction
                id="proxy-test"
                icon="signal"
                title={t("Test proxy")}
                disabled
                disabledReason={
                  configured
                    ? t("Testing the proxy is not available yet")
                    : t("No proxy is configured")
                }
              />
              <RowAction
                id="proxy-edit"
                icon="pencil"
                title={t("Edit")}
                onClick={() => setEditing(true)}
              />
            </RowActions>
          }
        />
      </AdminList>
      {editing && <ProxyModal rows={rows} onSave={onSave} onClose={() => setEditing(false)} />}
    </AdminSection>
  );
}

function ProxyModal({ rows, onSave, onClose }: { rows: Rows; onSave: Save; onClose: () => void }) {
  const t = useT();
  const get = (key: string) => rows[key];
  const [target, setTarget] = useState(show(get("proxy.target")?.value) || "url");
  const [url, setUrl] = useState(show(get("proxy.url")?.value));
  const [bypass, setBypass] = useState(show(get("proxy.bypass")?.value));
  const [cats, setCats] = useState<Record<string, boolean>>(
    Object.fromEntries(CATEGORIES.map(([key]) => [key, get(`proxy.${key}`)?.value !== false])),
  );
  const locked = (key: string) => get(key)?.editable === false;
  const submit = (e: FormEvent) => {
    e.preventDefault();
    const changes: [string, string, unknown][] = [
      ["proxy.target", target, show(get("proxy.target")?.value) || "url"],
      ["proxy.url", url, show(get("proxy.url")?.value)],
      ["proxy.bypass", bypass, show(get("proxy.bypass")?.value)],
      ...CATEGORIES.map(
        ([key]) =>
          [
            `proxy.${key}`,
            String(cats[key]),
            get(`proxy.${key}`)?.value !== false ? "true" : "false",
          ] as [string, string, unknown],
      ),
    ];
    for (const [key, value, current] of changes) {
      // The password shows as ****: submitted unchanged, the saved one is kept.
      if (value !== current && !(key === "proxy.url" && value === mask(show(current))))
        onSave(key, value);
    }
    onClose();
  };
  const sourceHint = (key: string) =>
    locked(key) ? (
      <span className="text-xs text-base-content/50">{t("read-only (set via environment)")}</span>
    ) : null;
  return (
    <AdminModal
      id="proxy-modal"
      icon="globe-alt"
      title={t("Outbound proxy")}
      subtitle={t("HTTP or HTTPS proxy for outgoing requests")}
      onClose={onClose}
    >
      <form id="proxy-form" onSubmit={submit}>
        <p className="text-sm text-base-content/70 mb-4">
          {t(
            "Mydia sends its outgoing HTTP requests through this proxy. Local and private addresses always go direct. Leave the URL empty to fall back to HTTPS_PROXY or HTTP_PROXY when set.",
          )}
        </p>
        <div>
          <div className="flex items-center gap-2">
            <span className="text-sm font-medium">{t("Send requests through")}</span>
            {get("proxy.target") && (
              <ConfigSourceBadge source={get("proxy.target")!.source} size="xs" />
            )}
            {sourceHint("proxy.target")}
          </div>
          <SelectField
            id="proxy-target-select"
            name="proxy[target]"
            value={target}
            disabled={locked("proxy.target")}
            onChange={(e) => setTarget(e.target.value)}
            options={[
              [t("External proxy URL"), "url"],
              ...(rows["vpn.enabled"]?.value === true
                ? ([[t("Built-in VPN"), "vpn"]] as const)
                : []),
            ]}
          />
          <p className="text-xs text-base-content/60 mb-3">
            {t("The built-in VPN is offered once it is set up in the VPN row below.")}
          </p>
        </div>
        <div className="mb-3">
          <span className="text-sm font-medium">{t("Use the proxy for")}</span>
          <div id="proxy-categories" className="filter flex flex-wrap gap-2 mt-1">
            {CATEGORIES.map(([key]) => (
              <input
                key={key}
                id={`proxy-category-${key}`}
                type="checkbox"
                className="btn btn-sm"
                value="true"
                aria-label={
                  { indexers: t("Indexers"), metadata: t("Metadata"), other: t("Other") }[key]
                }
                checked={cats[key]}
                disabled={locked(`proxy.${key}`)}
                onChange={(e) => setCats({ ...cats, [key]: e.target.checked })}
              />
            ))}
          </div>
          <p className="text-xs text-base-content/60">
            {t("Local and private addresses always go direct, whatever is selected.")}
          </p>
        </div>
        <div>
          <div className="flex items-center gap-2">
            <span className="text-sm font-medium">{t("Proxy URL")}</span>
            {get("proxy.url") && <ConfigSourceBadge source={get("proxy.url")!.source} size="xs" />}
            {sourceHint("proxy.url")}
          </div>
          <Field
            type="text"
            name="proxy[url]"
            aria-label={t("Proxy URL")}
            placeholder="http://user:password@proxy:3128"
            autoComplete="off"
            className="input input-bordered w-full font-mono"
            hint={t("The password shows as ****. Leave it that way to keep the saved one.")}
            value={url}
            disabled={locked("proxy.url")}
            onChange={(e) => setUrl(e.target.value)}
          />
        </div>
        <div>
          <div className="flex items-center gap-2">
            <span className="text-sm font-medium">{t("Bypass")}</span>
            {get("proxy.bypass") && (
              <ConfigSourceBadge source={get("proxy.bypass")!.source} size="xs" />
            )}
            {sourceHint("proxy.bypass")}
          </div>
          <Field
            type="text"
            name="proxy[bypass]"
            aria-label={t("Bypass")}
            placeholder="10.0.0.0/8,.lan,nas.home.example"
            autoComplete="off"
            className="input input-bordered w-full font-mono"
            hint={t("Comma-separated hosts, domains, IP addresses or CIDR ranges.")}
            value={bypass}
            disabled={locked("proxy.bypass")}
            onChange={(e) => setBypass(e.target.value)}
          />
        </div>
        <AdminModalActions>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button id="proxy-save" type="submit" className="btn btn-primary">
            {t("Save")}
          </button>
        </AdminModalActions>
      </form>
    </AdminModal>
  );
}

/** `VpnComponents.vpn_section/1`; the edit modal lists the `vpn.*` settings. */
export function VpnSection({ rows, onSave }: { rows: Rows; onSave: Save }) {
  const t = useT();
  const [editing, setEditing] = useState(false);
  const enabled = rows["vpn.enabled"];
  if (!enabled) return null;
  const vpnRows = Object.values(rows).filter((r): r is Row => !!r && r.key.startsWith("vpn."));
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
          descriptor={
            // SIMPLIFIED(settings): the VPN's live status (connected, leak checks, warnings) is not reported by
            // the API; the row says only whether it is switched on.
            <span id="vpn-state-value">
              {enabled.value === true ? t("Enabled") : t("Not configured")}
            </span>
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
          subtitle={t("Experimental")}
          onClose={() => setEditing(false)}
          actions={
            <button type="button" className="btn btn-primary" onClick={() => setEditing(false)}>
              {t("Done")}
            </button>
          }
        >
          <div className="divide-y divide-base-300 rounded-box bg-base-200">
            {vpnRows.map((row) => (
              <div
                key={row.key}
                data-setting={row.key}
                className="flex flex-wrap items-center justify-between gap-3 p-3"
              >
                <div className="min-w-0">
                  <span className="font-medium">{t(row.label)}</span>{" "}
                  <ConfigSourceBadge source={row.source} />
                  <div className="font-mono text-xs text-base-content/50">{row.key}</div>
                </div>
                <SettingControl row={row} onSave={(value) => onSave(row.key, value)} />
              </div>
            ))}
          </div>
        </AdminModal>
      )}
    </AdminSection>
  );
}
