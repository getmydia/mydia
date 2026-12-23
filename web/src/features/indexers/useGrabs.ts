import { type QueryClient, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useEventPayload } from "../../app/events";
import { useT } from "../../i18n";
import { downloadsKeys, type GrabEventTopic, grabEventPayload } from "../downloads/api";
import { type ManualGrabRequest, manualGrab } from "./api";

export type GrabDownload = components["schemas"]["GrabDownload"];

/** What became of a grab: the `download.grab_*` event that ended it. */
export type GrabOutcome = { topic: GrabEventTopic; reason?: string };

const CHECK_EVERY_MS = 3000;

/** Where a grab stands; null when its row is gone. */
const grabQuery = (id: string) => ({
  queryKey: [...downloadsKeys.all, "grab", id],
  queryFn: async () => {
    const { data, response } = await api.GET("/api/v1/downloads/{id}/grab", {
      params: { path: { id } },
    });
    if (!data && response.status !== 404) {
      throw new Error(`grab status: ${response.status}`);
    }
    return data ?? null;
  },
  staleTime: 0,
  gcTime: 0,
});

/** What a `download.grab_*` event would have refreshed, had it arrived. */
function refreshDownloads(queryClient: QueryClient) {
  for (const queryKey of [downloadsKeys.lists(), ["nav", "downloads-active"], ["library"]]) {
    void queryClient.invalidateQueries({ queryKey });
  }
}

/**
 * Manual grabs and what becomes of them. The server answers a grab before the
 * download client does and reports the outcome as a `download.grab_*` event. An
 * event can be lost (a proxy that buffers the stream, a dropped connection), so
 * the row of a grab still waiting for its own is also read every few seconds.
 *
 * `T` is what the caller needs to know of the grab when its outcome arrives.
 */
export function useGrabs<T>(
  onOutcome: (grab: { of: T; download: GrabDownload }, outcome: GrabOutcome) => void,
) {
  const waiting = useRef(new Map<string, { of: T; download: GrabDownload }>());
  // The outcomes that beat the answer to their grab's request.
  const early = useRef(new Map<string, GrabOutcome>());
  const requests = useRef(0);

  const settle = (id: string, outcome: GrabOutcome) => {
    const grab = waiting.current.get(id);
    if (grab) {
      waiting.current.delete(id);
      onOutcome(grab, outcome);
    } else if (requests.current > 0) {
      early.current.set(id, outcome);
    }
  };
  const t = useT();
  const queryClient = useQueryClient();
  /** What a grab's row says of it, or null while it is still on its way to the client. */
  const read = async (id: string): Promise<GrabOutcome | null> => {
    const grab = await queryClient.fetchQuery(grabQuery(id));
    switch (grab?.status) {
      case "pending":
        return null;
      case "completed":
        return { topic: "download.grab_completed" };
      case "failed":
        return { topic: "download.grab_failed", reason: grab.reason ?? undefined };
      default:
        // The row is gone: refused as a duplicate, or removed by someone. It does not say which.
        return {
          topic: "download.grab_failed",
          reason: t("It was removed or is already downloading"),
        };
    }
  };
  const latest = useRef({ settle, read });
  useEffect(() => {
    latest.current = { settle, read };
  });

  const onEvent = (topic: GrabEventTopic) => (payload: unknown) => {
    const event = grabEventPayload(payload);
    if (event) {
      settle(event.download_id, { topic, reason: event.reason });
    }
  };
  useEventPayload("download.grab_completed", onEvent("download.grab_completed"));
  useEventPayload("download.grab_failed", onEvent("download.grab_failed"));
  useEventPayload("download.grab_duplicate", onEvent("download.grab_duplicate"));

  useEffect(() => {
    let checking = false;
    const check = async () => {
      if (checking) {
        return;
      }
      checking = true;
      for (const id of [...waiting.current.keys()]) {
        // A failed read says nothing of the grab; the next one asks again.
        const outcome = await latest.current.read(id).catch(() => null);
        if (outcome && waiting.current.has(id)) {
          latest.current.settle(id, outcome);
          refreshDownloads(queryClient);
        }
      }
      checking = false;
    };
    const timer = setInterval(() => void check(), CHECK_EVERY_MS);
    return () => {
      clearInterval(timer);
      waiting.current.clear();
    };
  }, [queryClient]);

  /** Starts a grab; rejects when the server refuses it. */
  return async (request: ManualGrabRequest, of: T): Promise<GrabDownload> => {
    requests.current += 1;
    try {
      const { download } = await manualGrab(request);
      waiting.current.set(download.id, { of, download });
      const outcome = early.current.get(download.id);
      if (outcome) {
        latest.current.settle(download.id, outcome);
      }
      return download;
    } finally {
      requests.current -= 1;
      if (requests.current === 0) {
        early.current.clear();
      }
    }
  };
}
