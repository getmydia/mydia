import { type QueryClient, type QueryKey, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef } from "react";

/**
 * Live updates: `GET /api/v1/events` streams the server's event bus as SSE,
 * one SSE event name per topic. Feature folders say which queries a topic
 * makes stale; `resync` (the server dropped events for this client) makes
 * everything stale. A page that needs the event itself (not just a refetch)
 * subscribes to its payload with `useEventPayload`.
 */
const registry = new Map<string, QueryKey[]>();
const subscribers = new Map<string, Set<(payload: unknown) => void>>();
const onReconnect: QueryKey[] = [];
const onRegister = new Set<(topic: string) => void>();

/** Invalidate `queryKeys` whenever an event on `topic` arrives. */
export function registerEventInvalidations(topic: string, queryKeys: QueryKey[]) {
  registry.set(topic, [...(registry.get(topic) ?? []), ...queryKeys]);
  for (const fn of onRegister) {
    fn(topic);
  }
}

/**
 * Invalidate `queryKeys` when the stream opens again after a drop. The server does not repeat what
 * happened meanwhile, so this is for state that is kept from event payloads and not asked for
 * otherwise.
 */
export function registerReconnectInvalidations(queryKeys: QueryKey[]) {
  onReconnect.push(...queryKeys);
}

/** Calls `fn` with each event's payload on `topic`; returns the unsubscribe. */
export function subscribeEvent(topic: string, fn: (payload: unknown) => void): () => void {
  const set = subscribers.get(topic) ?? new Set();
  subscribers.set(topic, set.add(fn));
  for (const attach of onRegister) {
    attach(topic);
  }
  return () => {
    set.delete(fn);
  };
}

/** `subscribeEvent` for the life of a component; `fn` may change between renders. */
export function useEventPayload(topic: string, fn: (payload: unknown) => void) {
  const latest = useRef(fn);
  useEffect(() => {
    latest.current = fn;
  });
  useEffect(() => subscribeEvent(topic, (payload) => latest.current(payload)), [topic]);
}

/** The `payload` of an SSE envelope (`{topic, at, payload}`), or undefined when unreadable. */
function payloadOf(e: Event): unknown {
  try {
    return (JSON.parse((e as MessageEvent<string>).data) as { payload?: unknown }).payload;
  } catch {
    return undefined;
  }
}

/** The least time between two refetches the events of one topic cause. */
const COALESCE_MS = 1000;

/**
 * Refetches a topic's queries at once, then at most once per `COALESCE_MS` while its events keep
 * coming: a scan or a job queue publishes many a second, and a refetch per event would pile up.
 */
function coalesced(refetch: () => void) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let again = false;
  const run = () => {
    refetch();
    again = false;
    timer = setTimeout(() => {
      timer = undefined;
      if (again) {
        run();
      }
    }, COALESCE_MS);
  };
  return {
    trigger: () => {
      if (timer === undefined) {
        run();
      } else {
        again = true;
      }
    },
    stop: () => clearTimeout(timer),
  };
}

/** Opens the stream; returns a function that closes it. */
export function startLiveEvents(queryClient: QueryClient): () => void {
  if (typeof EventSource === "undefined") {
    return () => {};
  }
  const source = new EventSource("/api/v1/events");
  const attached = new Set<string>();
  const stops: (() => void)[] = [];
  const attach = (topic: string) => {
    if (attached.has(topic)) {
      return;
    }
    attached.add(topic);
    const { trigger, stop } = coalesced(() => {
      for (const queryKey of registry.get(topic) ?? []) {
        void queryClient.invalidateQueries({ queryKey });
      }
    });
    stops.push(stop);
    source.addEventListener(topic, (e) => {
      trigger();
      const fns = subscribers.get(topic);
      if (fns?.size) {
        const payload = payloadOf(e);
        if (payload !== undefined) {
          for (const fn of fns) {
            fn(payload);
          }
        }
      }
    });
  };
  for (const topic of registry.keys()) {
    attach(topic);
  }
  for (const topic of subscribers.keys()) {
    attach(topic);
  }
  onRegister.add(attach);
  let dropped = false;
  source.addEventListener("error", () => {
    dropped = true;
  });
  source.addEventListener("open", () => {
    if (dropped) {
      dropped = false;
      for (const queryKey of onReconnect) {
        void queryClient.invalidateQueries({ queryKey });
      }
    }
  });
  source.addEventListener("resync", () => void queryClient.invalidateQueries());
  return () => {
    onRegister.delete(attach);
    for (const stop of stops) {
      stop();
    }
    source.close();
  };
}

/** One stream per tab: mounted by the authenticated `Shell`, and by the pages outside it that listen. */
export function useLiveEvents() {
  const queryClient = useQueryClient();
  useEffect(() => startLiveEvents(queryClient), [queryClient]);
}
