import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { api } from "../../api/client";
import { meQuery, type User, useMe } from "../../app/auth";
import { type MediaRequestView, myRequestsQuery } from "./api";

/** When a request was approved or rejected, in milliseconds; null while it is pending. */
function decidedAt(request: MediaRequestView): number | null {
  const at =
    request.status === "approved"
      ? request.approved_at
      : request.status === "rejected"
        ? request.rejected_at
        : null;
  return at ? Date.parse(at) : null;
}

/** The newest decision the user has seen (the `requests_seen_at` preference); 0 before the first. */
function seenAt(user: User | null | undefined): number {
  const stored = user?.preferences?.requests_seen_at;
  const at = typeof stored === "string" ? Date.parse(stored) : Number.NaN;
  return Number.isNaN(at) ? 0 : at;
}

const isNew = (request: MediaRequestView, seen: number) => (decidedAt(request) ?? 0) > seen;

/** How many of a guest's requests were decided since they last opened My Requests. */
export function useRequestUpdateCount(): number {
  const me = useMe().data;
  // Only guests submit requests, so only they have the page this points to.
  const guest = me?.role === "guest";
  const requests = useQuery({ ...myRequestsQuery("all", "all"), enabled: guest, retry: false });
  if (!guest) {
    return 0;
  }
  const seen = seenAt(me);
  return (requests.data ?? []).filter((request) => isNew(request, seen)).length;
}

/**
 * Marks every decision in `requests` as seen, and returns which ones are new to
 * this visit. `requests` is undefined while the full list is not on screen.
 */
export function useSeeRequests(
  requests: MediaRequestView[] | undefined,
): (request: MediaRequestView) => boolean {
  const queryClient = useQueryClient();
  const me = useMe().data;
  const seen = seenAt(me);
  const [seenBefore] = useState(seen);
  // Once per decision, so a save that fails is not repeated in a loop.
  const sent = useRef(seen);
  const latest = Math.max(0, ...(requests ?? []).map((request) => decidedAt(request) ?? 0));

  useEffect(() => {
    if (latest <= seen || latest <= sent.current) {
      return;
    }
    sent.current = latest;
    void (async () => {
      const { data } = await api.PATCH("/api/v1/accounts/me/preferences", {
        body: { requests_seen_at: new Date(latest).toISOString() },
      });
      if (data) {
        queryClient.setQueryData<User | null>(meQuery.queryKey, (user) =>
          user ? { ...user, preferences: data as User["preferences"] } : user,
        );
      }
    })();
  }, [latest, seen, queryClient]);

  return (request) => isNew(request, seenBefore);
}
