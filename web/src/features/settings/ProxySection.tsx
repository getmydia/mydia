import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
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
  Field,
  HeroIcon,
  RowAction,
  RowActions,
  SelectField,
} from "../accounts/kit";
import {
  type ProxySettings,
  type ProxyTestResult,
  proxySettingsQuery,
  saveProxy,
  testProxy,
  type ValueSource,
  vpnKeys,
} from "./vpnApi";

const CATEGORIES = ["indexers", "metadata", "other"] as const;

const useCategoryLabels = () => {
  const t = useT();
  return { indexers: t("Indexers"), metadata: t("Metadata"), other: t("Other") };
};

const fieldOf = (settings: ProxySettings, name: string) =>
  settings.fields.find((f) => f.name === name);

/** `proxy_source_badge/1`: a value from a standard proxy variable names it. */
function SourceBadge({
  source,
  standardLabel,
  size,
}: {
  source: ValueSource;
  standardLabel: string;
  size?: "sm" | "xs";
}) {
  if (source === "standard_env") {
    return (
      <span className={`badge badge-info badge-outline ${size === "xs" ? "badge-xs" : "badge-sm"}`}>
        {standardLabel}
      </span>
    );
  }
  return <ConfigSourceBadge source={source} size={size} />;
}

/** `ProxyComponents.proxy_section/1`, its edit modal and its connection test. */
export function ProxySection({ onFlash }: { onFlash: (flash: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const query = useQuery(proxySettingsQuery());
  const labels = useCategoryLabels();
  const [editing, setEditing] = useState(false);
  const test = useMutation({ mutationFn: testProxy });
  const settings = query.data;
  if (!settings) {
    return null;
  }
  const value = (name: string) => fieldOf(settings, name)?.value ?? "";
  const url = value("url");
  const vpn = value("target") === "vpn";
  const error = settings.config_error;
  const used = CATEGORIES.filter((key) => value(key) === "true").map((key) => labels[key]);

  const descriptor = () => {
    if (vpn) {
      return <span id="proxy-url-value">{t("Built-in VPN")}</span>;
    }
    if (url) {
      return (
        <span id="proxy-url-value" className="font-mono">
          {url}
        </span>
      );
    }
    if (error) {
      return (
        <span id="proxy-url-value" className="text-warning">
          <HeroIcon name="exclamation-triangle" className="w-4 h-4 align-text-bottom" />{" "}
          {t("%{var} is set but unusable: %{reason}. Requests go direct.", {
            var: error.name,
            reason: error.reason,
          })}
        </span>
      );
    }
    return <span id="proxy-url-value">{t("Not configured: requests go direct")}</span>;
  };

  return (
    <AdminSection id="proxy-settings" title={t("Outbound proxy")} icon="globe-alt">
      <AdminList id="proxy-list" isEmpty={false} empty={t("Proxy settings are unavailable.")}>
        <AdminRow
          id="proxy-row"
          title={
            <>
              {t("HTTP proxy")}
              <span id="proxy-source">
                <SourceBadge
                  source={fieldOf(settings, "url")?.source ?? "default"}
                  standardLabel="HTTP_PROXY env"
                />
              </span>
            </>
          }
          descriptor={descriptor()}
          details={
            <>
              {vpn && error && (
                <span id="proxy-target-error" className="block text-warning">
                  <HeroIcon name="exclamation-triangle" className="w-4 h-4 align-text-bottom" />{" "}
                  {t("%{var}: %{reason}. Requests that use it are refused.", {
                    var: error.name,
                    reason: error.reason,
                  })}
                </span>
              )}
              {settings.vpn_paused && (
                <span id="proxy-vpn-paused" className="block text-warning">
                  <HeroIcon name="pause-circle" className="w-4 h-4 align-text-bottom" />{" "}
                  {t(
                    "Requests that use the built-in VPN are paused until it reconnects: %{reason}.",
                    { reason: serverText(settings.vpn_paused) },
                  )}
                </span>
              )}
              <span id="proxy-categories-value" className="block">
                {t("Used for: %{categories}", {
                  categories: used.length > 0 ? used.join(", ") : t("nothing"),
                })}
              </span>
              <span id="proxy-bypass-value">
                {t("Bypass: %{hosts}", {
                  hosts:
                    value("bypass") || t("none (local and private addresses always go direct)"),
                })}
              </span>
              {(test.isPending || test.isSuccess || test.isError) && (
                <span id="proxy-test-result" className="block mt-1">
                  <TestResult pending={test.isPending} result={test.data} />
                </span>
              )}
            </>
          }
          actions={
            <RowActions>
              <RowAction
                id="proxy-test"
                icon="signal"
                title={t("Test proxy")}
                disabled={!settings.configured}
                disabledReason={settings.configured ? undefined : t("No proxy is configured")}
                loading={test.isPending}
                onClick={() => test.mutate()}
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
      {editing && (
        <ProxyModal
          settings={settings}
          onClose={() => setEditing(false)}
          onSaved={() => {
            // The last answer, or one still on its way, was about the previous proxy.
            test.reset();
            setEditing(false);
            onFlash({ kind: "info", text: t("Proxy settings saved") });
            void queryClient.invalidateQueries({ queryKey: vpnKeys.all });
          }}
        />
      )}
    </AdminSection>
  );
}

function TestResult({ pending, result }: { pending: boolean; result?: ProxyTestResult }) {
  const t = useT();
  if (pending) {
    return <span className="opacity-60">{t("Testing the proxy...")}</span>;
  }
  if (result?.status == null) {
    return (
      <span className="text-error">
        {t("Proxy test failed: %{message}", {
          message: result?.error ? serverText(result.error) : t("the test stopped unexpectedly"),
        })}
      </span>
    );
  }
  return (
    <span className={result.status >= 200 && result.status < 400 ? "text-success" : "text-warning"}>
      {t("The metadata relay answered HTTP %{status} through the proxy in %{ms} ms", {
        status: result.status,
        ms: result.ms ?? 0,
      })}
    </span>
  );
}

function ProxyModal({
  settings,
  onClose,
  onSaved,
}: {
  settings: ProxySettings;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const labels = useCategoryLabels();
  // What the form opened with: a live update of the row must not move it.
  const [initial] = useState(settings);
  const [values, setValues] = useState<Record<string, string>>(() =>
    Object.fromEntries(initial.fields.map((f) => [f.name, f.value])),
  );
  const [errors, setErrors] = useState<Record<string, string>>({});
  const save = useMutation({
    mutationFn: () => saveProxy(values),
    onSuccess: (result) => {
      setErrors(result.errors);
      if (result.saved) {
        onSaved();
      }
    },
  });
  const locked = (name: string) => fieldOf(initial, name)?.source === "environment_variable";
  const set = (name: string, value: string) => {
    setValues((current) => ({ ...current, [name]: value }));
    setErrors(({ [name]: _, ...rest }) => rest);
  };
  const submit = (e: FormEvent) => {
    e.preventDefault();
    save.mutate();
  };
  const heading = (name: string, label: string, standardLabel = "") => (
    <div className="flex items-center gap-2">
      <span className="text-sm font-medium">{label}</span>
      <SourceBadge
        source={fieldOf(initial, name)?.source ?? "default"}
        standardLabel={standardLabel}
        size="xs"
      />
      {locked(name) && (
        <span className="text-xs text-base-content/50">{t("read-only (set via environment)")}</span>
      )}
    </div>
  );
  const textField = (
    name: string,
    label: string,
    standardLabel: string,
    placeholder: string,
    help: string,
  ) => (
    <div>
      {heading(name, label, standardLabel)}
      <Field
        type="text"
        name={`proxy[${name}]`}
        aria-label={label}
        placeholder={placeholder}
        autoComplete="off"
        className="input input-bordered w-full font-mono"
        hint={help}
        error={errors[name] && serverText(errors[name])}
        value={values[name] ?? ""}
        disabled={locked(name)}
        onChange={(e) => set(name, e.target.value)}
      />
    </div>
  );
  return (
    <AdminModal
      id="proxy-modal"
      icon="globe-alt"
      title={t("Outbound proxy")}
      subtitle={t("HTTP or HTTPS proxy for outgoing requests")}
      onClose={onClose}
    >
      <form id="proxy-form" onSubmit={submit}>
        {save.isError && (
          <div role="alert" className="alert alert-error alert-soft mb-4">
            <HeroIcon name="exclamation-circle" className="size-5 shrink-0" />
            <span className="text-sm">
              {t("The settings could not be saved. Nothing was changed.")}
            </span>
          </div>
        )}
        <p className="text-sm text-base-content/70 mb-4">
          {t(
            "Mydia sends its outgoing HTTP requests through this proxy. Local and private addresses always go direct. Leave the URL empty to fall back to HTTPS_PROXY or HTTP_PROXY when set.",
          )}
        </p>
        <div>
          {heading("target", t("Send requests through"))}
          <SelectField
            id="proxy-target-select"
            name="proxy[target]"
            aria-label={t("Send requests through")}
            value={values.target}
            disabled={locked("target")}
            onChange={(e) => set("target", e.target.value)}
            options={[
              [t("External proxy URL"), "url"],
              ...(initial.vpn_offered ? ([[t("Built-in VPN"), "vpn"]] as const) : []),
            ]}
          />
          <p className="text-xs text-base-content/60 mb-3">
            {t("The built-in VPN is offered once it is set up in the VPN row below.")}
          </p>
        </div>
        <div className="mb-3">
          <span className="text-sm font-medium">{t("Use the proxy for")}</span>
          <div id="proxy-categories" className="filter flex flex-wrap gap-2 mt-1">
            {CATEGORIES.map((key) => (
              <input
                key={key}
                id={`proxy-category-${key}`}
                type="checkbox"
                className="btn btn-sm"
                value="true"
                aria-label={labels[key]}
                checked={values[key] === "true"}
                disabled={locked(key)}
                onChange={(e) => set(key, String(e.target.checked))}
              />
            ))}
          </div>
          <p className="text-xs text-base-content/60">
            {t("Local and private addresses always go direct, whatever is selected.")}
          </p>
        </div>
        {textField(
          "url",
          t("Proxy URL"),
          "HTTP_PROXY env",
          "http://user:password@proxy:3128",
          t("The password shows as ****. Leave it that way to keep the saved one."),
        )}
        {textField(
          "bypass",
          t("Bypass"),
          "NO_PROXY env",
          "10.0.0.0/8,.lan,nas.home.example",
          t("Comma-separated hosts, domains, IP addresses or CIDR ranges."),
        )}
        <AdminModalActions>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            id="proxy-save"
            type="submit"
            className="btn btn-primary"
            disabled={save.isPending}
          >
            {t("Save")}
          </button>
        </AdminModalActions>
      </form>
    </AdminModal>
  );
}
