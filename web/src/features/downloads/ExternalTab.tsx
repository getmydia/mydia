import { useT } from "../../i18n";
import type { ExternalTorrent } from "./api";
import { formatProgress, torrentStatusLabel } from "./format";
import { HeroIcon } from "./heroIcons";
import { LibrarySearchForm } from "./LibrarySearchForm";

/** The External tab (`#external-torrents` in `index.html.heex`): client torrents Mydia does not manage. */
export function ExternalTab({
  torrents,
  failedClients,
  canEdit,
  rescanning,
  searchOpenFor,
  matching,
  onRescan,
  onToggleSearch,
  onMatch,
}: {
  torrents: ExternalTorrent[];
  failedClients: string[];
  canEdit: boolean;
  rescanning: boolean;
  searchOpenFor: string | null;
  matching: boolean;
  onRescan: () => void;
  onToggleSearch: (id: string) => void;
  onMatch: (torrentId: string, mediaItemId: string) => void;
}) {
  const t = useT();
  return (
    <div className="flex flex-col gap-3">
      <div id="external-intro" role="note" className="alert alert-info alert-soft">
        <HeroIcon name="information-circle" className="size-5 shrink-0" />
        <span className="text-sm">
          {t(
            "Torrents in your download clients that Mydia does not manage. They are not tracked and nothing is imported from them.",
          )}
        </span>
        {canEdit && (
          <button
            id="external-rescan"
            type="button"
            className="btn btn-sm btn-ghost shrink-0"
            disabled={rescanning}
            onClick={onRescan}
          >
            <HeroIcon name="arrow-path" className={`size-4 ${rescanning ? "animate-spin" : ""}`} />{" "}
            {t("Rescan")}
          </button>
        )}
      </div>

      {failedClients.length > 0 && (
        <div id="external-failed-clients" className="alert alert-warning">
          <HeroIcon name="exclamation-triangle" className="w-5 h-5" />
          <span>
            {t("Could not read %{clients}. This list may be incomplete.", {
              clients: failedClients.join(", "),
            })}
          </span>
        </div>
      )}

      <ul id="external-torrents" className="list -mx-3 sm:-mx-4">
        {torrents.map((torrent) => (
          <li key={torrent.id} id={`external-${torrent.id}`} className="list-row px-3 sm:px-4 py-3">
            <div className="list-col-grow min-w-0">
              <div className="font-medium text-sm truncate">{torrent.title}</div>
              <div className="text-xs opacity-60 flex items-center gap-1.5 mt-0.5">
                <span className="badge badge-xs badge-ghost">
                  {torrentStatusLabel(t, torrent.status)}
                </span>
                <span>{torrent.client}</span>
                {["downloading", "seeding"].includes(torrent.status) && (
                  <>
                    <span>•</span>
                    <span>{formatProgress(torrent.progress)}%</span>
                  </>
                )}
                {torrent.excluded_by_policy && (
                  <>
                    <span>•</span>
                    <span
                      title={t(
                        "This client's External torrents setting tells Mydia not to adopt it",
                      )}
                    >
                      {t("Not adopted by client setting")}
                    </span>
                  </>
                )}
              </div>
              {searchOpenFor === torrent.id && (
                <LibrarySearchForm
                  id={torrent.id}
                  disabled={matching}
                  onSelect={(item) => onMatch(torrent.id, item.id)}
                />
              )}
            </div>
            {canEdit && (
              <div className="flex gap-1">
                <button
                  id={`external-search-${torrent.id}`}
                  type="button"
                  className="btn btn-square btn-ghost btn-sm"
                  title={t("Search library to match")}
                  aria-label={t("Search library to match")}
                  aria-expanded={searchOpenFor === torrent.id}
                  onClick={() => onToggleSearch(torrent.id)}
                >
                  <HeroIcon name="magnifying-glass" className="size-4" />
                </button>
              </div>
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}
