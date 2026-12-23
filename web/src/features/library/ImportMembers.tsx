import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { errorMessage } from "../accounts/messages";
import { Icon } from "./icons";
import {
  basename,
  type Candidate,
  episodeBadge,
  folderOf,
  groupDomKey,
  importKey,
  type T,
} from "./importModel";

type MembersData = components["schemas"]["LibraryImportMembers"];

export function membersKey(libraryPathId: string, anchorKey: string) {
  return [...importKey, "members", libraryPathId, anchorKey] as const;
}

export function GroupMembers({
  libraryPathId,
  anchorKey,
  mediaType,
  onFlash,
  onChanged,
}: {
  libraryPathId: string;
  anchorKey: string;
  mediaType: string | null | undefined;
  onFlash: (flash: Flash) => void;
  onChanged: () => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const isMovie = mediaType === "movie";
  const query = useQuery({
    queryKey: membersKey(libraryPathId, anchorKey),
    queryFn: async () => {
      const { data, error, response } = await api.GET(
        "/api/v1/library/import/groups/{anchor_key}/members",
        {
          params: { path: { anchor_key: anchorKey }, query: { library_path_id: libraryPathId } },
        },
      );
      if (!response.ok || !data) {
        throw new Error("could not load members", { cause: error });
      }
      return data;
    },
  });

  const updateMember = (updated: Candidate) => {
    queryClient.setQueryData<MembersData>(membersKey(libraryPathId, anchorKey), (old) =>
      old
        ? {
            ...old,
            candidates: old.candidates.map((c) => (c.id === updated.id ? updated : c)),
          }
        : old,
    );
  };

  async function deleteMember(candidate: Candidate) {
    const filename = basename(candidate.relative_path);
    if (
      !window.confirm(
        t("Permanently delete %{filename} from disk? This cannot be undone.", { filename }),
      )
    ) {
      return;
    }
    const { data, error, response } = await api.DELETE("/api/v1/library/import/candidates/{id}", {
      params: { path: { id: candidate.id } },
    });
    if (response.ok && data) {
      updateMember(data);
      onFlash({ kind: "info", text: t("Deleting %{filename}.", { filename }) });
      onChanged();
      return;
    }
    if (response.status === 404) {
      onFlash({ kind: "info", text: t("That file is no longer pending.") });
      return;
    }
    onFlash({
      kind: "error",
      text: t("Could not queue the delete: %{reason}", {
        reason: serverText(errorMessage(error) ?? String(response.status)),
      }),
    });
  }

  if (query.isPending) {
    return (
      <div className="rounded-box bg-base-200/50 p-3">
        {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
        <span className="loading loading-spinner loading-sm" aria-label={t("Loading...")} />
      </div>
    );
  }
  if (query.isError) {
    return (
      <div role="alert" className="alert alert-error text-xs">
        <span>{t("An error occurred")}</span>
      </div>
    );
  }

  const domKey = groupDomKey(anchorKey);
  return (
    <ul
      id={`members-${domKey}`}
      className="divide-base-200/60 rounded-box max-h-80 divide-y overflow-y-auto bg-base-200/50 p-3"
    >
      {query.data?.candidates.map((candidate) => (
        <MemberRow
          key={candidate.id}
          candidate={candidate}
          isMovie={isMovie}
          t={t}
          onUpdated={updateMember}
          onDelete={() => void deleteMember(candidate)}
        />
      ))}
    </ul>
  );
}

function MemberRow({
  candidate,
  isMovie,
  t,
  onUpdated,
  onDelete,
}: {
  candidate: Candidate;
  isMovie: boolean;
  t: T;
  onUpdated: (updated: Candidate) => void;
  onDelete: () => void;
}) {
  const filename = basename(candidate.relative_path);
  const folder = folderOf(candidate.relative_path);
  const badge = episodeBadge(t, candidate);
  const serverSeason = candidate.season_number != null ? String(candidate.season_number) : "";
  const serverEpisode = candidate.episode_number != null ? String(candidate.episode_number) : "";
  const [season, setSeason] = useState(serverSeason);
  const [episode, setEpisode] = useState(serverEpisode);

  // biome-ignore lint/correctness/useExhaustiveDependencies: a different candidate resets the inputs to the server values
  useEffect(() => {
    setSeason(serverSeason);
    setEpisode(serverEpisode);
  }, [candidate.id, serverSeason, serverEpisode]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: save only when the user edits season or episode
  useEffect(() => {
    if (season === serverSeason && episode === serverEpisode) {
      return;
    }
    const id = setTimeout(() => {
      void saveEpisode(candidate.id, season, episode);
    }, 400);
    return () => clearTimeout(id);
  }, [season, episode, serverSeason, serverEpisode]);

  async function saveEpisode(id: string, s: string, e: string) {
    const body = {
      season: s.trim() === "" ? null : s.trim(),
      episode: e.trim() === "" ? null : e.trim(),
    };
    const { data, response } = await api.PATCH("/api/v1/library/import/candidates/{id}/episode", {
      params: { path: { id } },
      body,
    });
    if (response.ok && data) {
      onUpdated(data);
    }
  }

  return (
    <li
      id={`candidate-${candidate.id}`}
      className="flex flex-col justify-between gap-2.5 py-2 first:pt-0 last:pb-0 sm:flex-row sm:items-center"
    >
      <div className="flex min-w-0 flex-1 items-center gap-2.5">
        <Icon name="film" className="h-4 w-4 shrink-0 text-base-content opacity-40" />
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <span
              id={`member-${candidate.id}`}
              className="truncate font-mono text-xs font-medium text-base-content/90"
              title={candidate.relative_path}
            >
              {filename}
            </span>
            {!isMovie && (
              <span
                className={`badge badge-xs shrink-0 font-mono font-medium ${
                  badge.known ? "badge-primary/20 text-primary" : "badge-warning/20 text-warning"
                }`}
              >
                {badge.label}
              </span>
            )}
          </div>
          {folder && (
            <p className="mt-0.5 truncate font-mono text-[11px] text-base-content/50">{folder}</p>
          )}
          {candidate.queue_error && (
            <p
              id={`member-error-${candidate.id}`}
              className="mt-0.5 flex items-start gap-1 text-[11px] text-warning"
            >
              <Icon name="exclamation-triangle" className="mt-px h-3 w-3 shrink-0" />
              <span>{candidate.queue_error}</span>
            </p>
          )}
        </div>
      </div>

      {candidate.queued_op === "delete" ? (
        <span
          id={`member-deleting-${candidate.id}`}
          className="badge badge-error badge-outline badge-xs shrink-0 gap-1 self-end sm:self-center"
        >
          <span className="loading loading-spinner loading-xs" /> {t("Deleting…")}
        </span>
      ) : (
        <div className="flex shrink-0 items-center gap-1.5 self-end sm:self-center">
          {!isMovie && (
            <form
              id={`member-form-${candidate.id}`}
              onSubmit={(e) => e.preventDefault()}
              className="flex items-center gap-1.5"
            >
              <div className="join items-center rounded-lg border border-base-300 bg-base-100 shadow-xs">
                <span className="join-item px-1.5 font-mono text-[11px] font-bold text-base-content/60">
                  S
                </span>
                <input
                  type="number"
                  name="season"
                  value={season}
                  onChange={(e) => setSeason(e.target.value)}
                  placeholder="--"
                  min="0"
                  max="999"
                  aria-label={t("Season for %{filename}", { filename })}
                  className="join-item input input-xs w-14 border-0 text-center font-mono focus:outline-none [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none"
                />
                <span className="join-item px-1.5 font-mono text-[11px] font-bold text-base-content/60">
                  E
                </span>
                <input
                  type="number"
                  name="episode"
                  value={episode}
                  onChange={(e) => setEpisode(e.target.value)}
                  placeholder="--"
                  min="0"
                  max="9999"
                  aria-label={t("Episode for %{filename}", { filename })}
                  className="join-item input input-xs w-16 border-0 text-center font-mono focus:outline-none [appearance:textfield] [&::-webkit-inner-spin-button]:appearance-none [&::-webkit-outer-spin-button]:appearance-none"
                />
              </div>
            </form>
          )}
          {candidate.queued_op == null && (
            <button
              type="button"
              id={`delete-member-${candidate.id}`}
              title={t("Delete from disk")}
              aria-label={t("Delete %{filename}", { filename })}
              onClick={onDelete}
              className="btn btn-ghost btn-square btn-xs text-error/70 transition-colors hover:bg-error/10 hover:text-error"
            >
              <Icon name="trash" className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
      )}
    </li>
  );
}
