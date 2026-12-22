import { queryOptions } from "@tanstack/react-query";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import type { useT } from "../../i18n";
import { check } from "../accounts/adminUi";

type Translate = ReturnType<typeof useT>;
export type VpnSettings = components["schemas"]["VpnSettingsView"];
export type VpnField = components["schemas"]["VpnField"];
export type VpnProvider = components["schemas"]["VpnProvider"];
export type VpnTile = components["schemas"]["VpnTile"];
export type VpnLeak = components["schemas"]["VpnLeak"];
export type ProxySettings = components["schemas"]["ProxySettingsView"];
export type ProxyTestResult = components["schemas"]["ProxyTestResult"];
export type ValueSource = components["schemas"]["VpnValueSource"];
export type SaveResult = components["schemas"]["SaveVpnResponse"];

export const vpnKeys = {
  all: ["vpn"] as const,
  settings: () => [...vpnKeys.all, "settings"] as const,
  proxy: () => [...vpnKeys.all, "proxy"] as const,
};
registerEventInvalidations("vpn.status_changed", [[...vpnKeys.all]]);
registerEventInvalidations("settings.config_reloaded", [[...vpnKeys.all]]);

export const vpnSettingsQuery = () =>
  queryOptions({
    queryKey: vpnKeys.settings(),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/vpn/settings");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load the VPN settings");
      }
      return data;
    },
  });

export const proxySettingsQuery = () =>
  queryOptions({
    queryKey: vpnKeys.proxy(),
    queryFn: async () => {
      const { data, error, response } = await api.GET("/api/v1/vpn/proxy");
      check(response.ok, error);
      if (!data) {
        throw new Error("could not load the proxy settings");
      }
      return data;
    },
  });

export async function saveVpn(
  values: Record<string, string>,
  confirmOff: boolean,
): Promise<SaveResult> {
  const { data, error, response } = await api.PUT("/api/v1/vpn/settings", {
    body: { values, confirm_off: confirmOff },
  });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not save the VPN settings");
  }
  return data;
}

export async function saveProxy(values: Record<string, string>): Promise<SaveResult> {
  const { data, error, response } = await api.PUT("/api/v1/vpn/proxy", { body: { values } });
  check(response.ok, error);
  if (!data) {
    throw new Error("could not save the proxy settings");
  }
  return data;
}

export async function testProxy(): Promise<ProxyTestResult> {
  const { data, error, response } = await api.POST("/api/v1/vpn/proxy/test");
  check(response.ok, error);
  if (!data) {
    throw new Error("could not test the proxy");
  }
  return data;
}

type Tone = "success" | "warning" | "error" | "neutral";

/** `VpnStatusComponents.vpn_tile/1` and `vpn_tone/1`. */
export function vpnTile(
  t: Translate,
  vpn: VpnTile | null | undefined,
): { tone: Tone; value: string; detail?: string | null } {
  switch (vpn?.state) {
    case undefined:
      return { tone: "warning", value: t("Unknown") };
    case "off":
      return { tone: "neutral", value: t("Off") };
    case "connecting":
      return { tone: "warning", value: t("Connecting") };
    case "connected":
      return {
        tone: "success",
        value: t("Connected"),
        detail: t("via %{provider}, public IP %{ip}", {
          provider: vpn?.provider ?? "?",
          ip: vpn?.public_ip ?? "?",
        }),
      };
    case "down":
      return { tone: "error", value: t("Down"), detail: vpn?.detail };
  }
}

/** `VpnComponents.leak_text/1`. */
export function leakText(t: Translate, leak: VpnLeak): string {
  switch (leak.state) {
    case "verified":
      return t("verified");
    case "verified_public_only":
      return t(
        "verified against the VPN's public address only (Mydia could not reach the relay directly)",
      );
    case "not_tunneled":
      return t("not tunneled");
    case "pending":
      return t("being checked");
    case "failed":
      return t("failed. %{why}", { why: leak.detail ?? "" });
  }
}
