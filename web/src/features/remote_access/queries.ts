import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";

export type Device = components["schemas"]["DeviceView"];
export type Claim = components["schemas"]["ClaimView"];
export type RemoteConfig = components["schemas"]["ConfigView"];

export const devicesKey = ["remote-access", "devices"] as const;
export const statusKey = ["remote-access", "status"] as const;
export const configKey = ["remote-access", "config"] as const;

/** `@refresh_interval_ms`: online badges and the p2p status move while a page sits open. */
export const REFRESH_MS = 10_000;

registerEventInvalidations("remote_access.claim_consumed", [[...devicesKey]]);

export const devicesQuery = {
  queryKey: devicesKey,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/remote-access/devices");
    if (error || !data) {
      throw new Error("could not load the devices", { cause: error });
    }
    return data;
  },
  refetchInterval: REFRESH_MS,
};

export const statusQuery = {
  queryKey: statusKey,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/remote-access/status");
    if (error || !data) {
      throw new Error("could not load the remote access status", { cause: error });
    }
    return data;
  },
  refetchInterval: REFRESH_MS,
};

export const configQuery = {
  queryKey: configKey,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/remote-access/config");
    if (error || !data) {
      throw new Error("could not load the remote access settings", { cause: error });
    }
    return data;
  },
  refetchInterval: REFRESH_MS,
};
