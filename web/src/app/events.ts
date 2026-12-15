import { type QueryClient, type QueryKey, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";

/**
 * Live updates: `GET /api/v1/events` streams the server's event bus as SSE,
 * one SSE event name per topic. Feature folders say which queries a topic
 * makes stale; `resync` (the server dropped events for this client) makes
 * everything stale.
 */
const registry = new Map<string, QueryKey[]>();
const onRegister = new Set<(topic: string) => void>();

/** Invalidate `queryKeys` whenever an event on `topic` arrives. */
export function registerEventInvalidations(topic: string, queryKeys: QueryKey[]) {
  registry.set(topic, [...(registry.get(topic) ?? []), ...queryKeys]);
  onRegister.forEach((fn) => fn(topic));
}

/** Opens the stream; returns a function that closes it. */
export function startLiveEvents(queryClient: QueryClient): () => void {
  if (typeof EventSource === "undefined") return () => {};
  const source = new EventSource("/api/v1/events");
  const attached = new Set<string>();
  const attach = (topic: string) => {
    if (attached.has(topic)) return;
    attached.add(topic);
    source.addEventListener(topic, () => {
      for (const queryKey of registry.get(topic) ?? []) {
        void queryClient.invalidateQueries({ queryKey });
      }
    });
  };
  registry.forEach((_, topic) => attach(topic));
  onRegister.add(attach);
  source.addEventListener("resync", () => void queryClient.invalidateQueries());
  return () => {
    onRegister.delete(attach);
    source.close();
  };
}

/** One stream per tab: mount once, in the authenticated `Shell`. */
export function useLiveEvents() {
  const queryClient = useQueryClient();
  useEffect(() => startLiveEvents(queryClient), [queryClient]);
}
