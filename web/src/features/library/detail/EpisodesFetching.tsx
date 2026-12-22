import { useQuery } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { api } from "../../../api/client";
import { useT } from "../../../i18n";
import { answer, useRefreshLibrary } from "./request";

const POLL_MS = 3000;

/**
 * `EpisodeFetchEvents.notice/1`: in place of an empty episode list while a background job
 * fetches a new show's episodes. Reads the show again once the job is done.
 */
export function EpisodesFetching({ id }: { id: string }) {
  const t = useT();
  const refresh = useRefreshLibrary();
  const { data: pending } = useQuery({
    queryKey: ["episode-fetch", id],
    queryFn: async () =>
      (
        await answer(
          api.GET("/api/v1/metadata/items/{id}/episode-fetch", { params: { path: { id } } }),
        )
      ).pending,
    refetchInterval: (query) => (query.state.data ? POLL_MS : false),
  });
  const wasPending = useRef(false);
  useEffect(() => {
    if (wasPending.current && pending === false) {
      refresh();
    }
    wasPending.current = pending === true;
  });
  if (!pending) {
    return null;
  }
  return (
    <div className="card bg-base-200 shadow-lg">
      <div
        id="episodes-fetching"
        role="status"
        className="flex items-center gap-2 p-6 text-base-content/70"
      >
        <span className="loading loading-spinner loading-sm" />
        {t("Fetching episodes...")}
      </div>
    </div>
  );
}
