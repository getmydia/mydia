import { queryOptions, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations, registerReconnectInvalidations } from "../../app/events";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { check, errorText } from "../accounts/adminUi";
import { AdminList, AdminRow, AdminSection, ConfigSourceBadge, HeroIcon } from "../accounts/kit";

type Tailscale = components["schemas"]["TailscaleView"];
type Status = components["schemas"]["TailscaleStatus"];

const tailscaleKey = ["remote-access", "tailscale"] as const;
registerEventInvalidations("tailscale.status_changed", [[...tailscaleKey]]);
registerEventInvalidations("settings.config_reloaded", [[...tailscaleKey]]);
registerReconnectInvalidations([[...tailscaleKey]]);

/** The Remote Access page links here. */
const SECTION_ID = "tailscale-settings";

/** Where the tailnet's admin turns HTTPS certificates on. */
const DNS_SETTINGS = "https://login.tailscale.com/admin/dns";

const tailscaleQuery = () =>
  queryOptions({
    queryKey: tailscaleKey,
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/remote-access/tailscale");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load the Tailscale connection");
      }
      return data;
    },
  });

async function setEnabled(enabled: boolean): Promise<Tailscale> {
  const { data, error, response } = await api.PUT("/api/v1/remote-access/tailscale", {
    body: { enabled },
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not save the Tailscale setting");
  }
  return data;
}

/** The server as a device on the user's tailnet, for opening this interface from anywhere. */
export function TailscaleSection({ onFlash }: { onFlash: (flash: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const query = useQuery(tailscaleQuery());
  const save = useMutation({
    mutationFn: setEnabled,
    onSuccess: (data) => {
      queryClient.setQueryData(tailscaleKey, data);
      // The status may have moved on, with its event, before this answer arrived.
      void queryClient.invalidateQueries({ queryKey: tailscaleKey });
    },
    onError: (error) => onFlash({ kind: "error", text: errorText(error, t("An error occurred")) }),
  });
  const view = query.data;
  const loaded = view !== undefined;
  // The router looks for a link's target before this section has loaded.
  useEffect(() => {
    if (loaded && window.location.hash === `#${SECTION_ID}`) {
      document.getElementById(SECTION_ID)?.scrollIntoView({ block: "center" });
    }
  }, [loaded]);
  if (!view) {
    return query.isError ? (
      <AdminSection id={SECTION_ID} title="Tailscale" icon="globe-alt">
        <div role="alert" className="alert alert-error">
          <span>{errorText(query.error, t("An error occurred"))}</span>
          <button
            type="button"
            className="btn btn-sm"
            disabled={query.isFetching}
            onClick={() => void query.refetch()}
          >
            {t("Retry")}
          </button>
        </div>
      </AdminSection>
    ) : null;
  }
  const { enabled, enabled_source: source, status } = view;
  return (
    <AdminSection id={SECTION_ID} title="Tailscale" icon="globe-alt">
      <AdminList id="tailscale-list" isEmpty={false} empty="">
        <AdminRow
          id="tailscale-row"
          title={
            <>
              {t("Connect Tailscale")}
              <span id="tailscale-experimental" className="badge badge-sm badge-warning badge-soft">
                {t("Experimental")}
              </span>
              <ConfigSourceBadge source={source} />
            </>
          }
          descriptor={
            <span id="tailscale-state">
              <StateText enabled={enabled} status={status} />
            </span>
          }
          details={
            <>
              <span className="block">
                {t(
                  "Opens this web interface from your own devices anywhere, at its own address on your Tailscale network.",
                )}
              </span>
              <span id="tailscale-players" className="block">
                {t("Paired players do not need this: they keep their own connection.")}
              </span>
              {enabled && status.state === "online" && <HttpsText status={status} />}
            </>
          }
          actions={
            source === "environment_variable" ? (
              <span className={`badge ${enabled ? "badge-success" : "badge-ghost"}`}>
                {enabled ? t("Enabled") : t("Disabled")}
              </span>
            ) : (
              <label className="label cursor-pointer gap-2">
                <span className="label-text text-xs">{enabled ? t("On") : t("Off")}</span>
                <input
                  id="tailscale-enabled"
                  type="checkbox"
                  className="toggle toggle-primary toggle-sm"
                  aria-label={t("Connect Tailscale")}
                  checked={enabled}
                  disabled={save.isPending}
                  onChange={() => save.mutate(!enabled)}
                />
              </label>
            )
          }
        />
      </AdminList>
    </AdminSection>
  );
}

function StateText({ enabled, status }: { enabled: boolean; status: Status }) {
  const t = useT();
  if (!enabled) {
    return t("Off");
  }
  switch (status.state) {
    case "needs_login":
      return (
        <>
          <span>{t("Waiting for your approval")}</span>
          {status.login_url && (
            <a
              id="tailscale-login"
              href={status.login_url}
              target="_blank"
              rel="noopener"
              className="btn btn-primary btn-xs ml-2"
            >
              {t("Approve this server in Tailscale")}
            </a>
          )}
        </>
      );
    case "online":
      return status.url ? (
        <a
          id="tailscale-url"
          href={status.url}
          target="_blank"
          rel="noopener"
          className="link link-info font-mono"
        >
          {status.url}
        </a>
      ) : (
        t("Connected")
      );
    case "error":
      return (
        <span className="text-error">
          {t("Not connected, trying again: %{reason}", { reason: serverText(status.error ?? "") })}
        </span>
      );
    // The setting is on: "off" only lasts until the server has read it.
    case "connecting":
    case "off":
      return t("Connecting");
  }
}

/** Why the address does not have HTTPS yet. */
function HttpsText({ status }: { status: Status }) {
  const t = useT();
  switch (status.https) {
    case "ready":
      return null;
    case "pending":
      return (
        <span id="tailscale-https" className="block">
          {t("The address moves to HTTPS once its certificate arrives, usually within a minute.")}
        </span>
      );
    case "failed":
      return (
        <span id="tailscale-https" className="block text-warning">
          <HeroIcon name="exclamation-triangle" className="w-4 h-4 align-text-bottom" />{" "}
          {t("No HTTPS certificate yet, trying again later: %{reason}", {
            reason: serverText(status.error ?? ""),
          })}
        </span>
      );
    case "disabled":
      return (
        <span id="tailscale-https" className="block text-warning">
          <HeroIcon name="exclamation-triangle" className="w-4 h-4 align-text-bottom" />{" "}
          {t("Turn on HTTPS Certificates in your Tailscale settings to open it over HTTPS.")}{" "}
          <a href={DNS_SETTINGS} target="_blank" rel="noopener" className="link link-info">
            {t("Tailscale DNS settings")}
          </a>
        </span>
      );
  }
}
