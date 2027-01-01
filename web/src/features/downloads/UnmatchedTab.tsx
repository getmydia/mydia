import { useT } from "../../i18n";
import type { UnmatchedTorrent } from "./api";
import { formatProgress, torrentStatusLabel } from "./format";
import { HeroIcon } from "./heroIcons";
import { LibrarySearchForm } from "./LibrarySearchForm";
import { ClientChip } from "./QueueParts";

const bestMatch = (torrent: UnmatchedTorrent) =>
  Math.max(0, ...torrent.suggestions.map((suggestion) => suggestion.confidence));

/** Torrents with a likely title first, the likeliest on top, then by name. */
export function sortUnmatched(torrents: UnmatchedTorrent[]): UnmatchedTorrent[] {
  return [...torrents].sort(
    (a, b) => bestMatch(b) - bestMatch(a) || a.title.localeCompare(b.title),
  );
}

/**
 * The Unmatched tab: every client torrent without a library title, whether its
 * name reads as a release or not (`#external-torrents` in `index.html.heex`,
 * where Elixir leaves the releases to the Issues tab).
 */
export function UnmatchedTab({
  torrents,
  failedClients,
  clientUrls,
  canEdit,
  rescanning,
  searchOpenFor,
  matching,
  onRescan,
  onToggleSearch,
  onMatch,
  onRemove,
}: {
  torrents: UnmatchedTorrent[];
  failedClients: string[];
  clientUrls: Record<string, string>;
  canEdit: boolean;
  rescanning: boolean;
  searchOpenFor: string | null;
  matching: boolean;
  onRescan: () => void;
  onToggleSearch: (id: string) => void;
  onMatch: (torrentId: string, mediaItemId: string) => void;
  onRemove: (torrent: UnmatchedTorrent) => void;
}) {
  const t = useT();
  return (
    <div className="flex flex-col gap-3">
      <div id="unmatched-intro" role="note" className="alert alert-info alert-soft">
        <HeroIcon name="information-circle" className="size-5 shrink-0" />
        <span className="text-sm">
          {t(
            "Torrents in your download clients that are not matched to a title in your library. Nothing is imported from a torrent until it is matched.",
          )}
        </span>
        {canEdit && (
          <button
            id="unmatched-rescan"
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
        <div id="unmatched-failed-clients" className="alert alert-warning">
          <HeroIcon name="exclamation-triangle" className="w-5 h-5" />
          <span>
            {t("Could not read %{clients}. This list may be incomplete.", {
              clients: failedClients.join(", "),
            })}
          </span>
        </div>
      )}

      <ul id="unmatched-torrents" className="list -mx-3 sm:-mx-4">
        {torrents.map((torrent) => (
          <UnmatchedRow
            key={torrent.id}
            torrent={torrent}
            clientUrl={clientUrls[torrent.client]}
            canEdit={canEdit}
            searchOpen={searchOpenFor === torrent.id}
            matching={matching}
            onToggleSearch={() => onToggleSearch(torrent.id)}
            onMatch={(mediaItemId) => onMatch(torrent.id, mediaItemId)}
            onRemove={() => onRemove(torrent)}
          />
        ))}
      </ul>
    </div>
  );
}

function UnmatchedRow({
  torrent,
  clientUrl,
  canEdit,
  searchOpen,
  matching,
  onToggleSearch,
  onMatch,
  onRemove,
}: {
  torrent: UnmatchedTorrent;
  clientUrl: string | undefined;
  canEdit: boolean;
  searchOpen: boolean;
  matching: boolean;
  onToggleSearch: () => void;
  onMatch: (mediaItemId: string) => void;
  onRemove: () => void;
}) {
  const t = useT();
  return (
    <li
      id={`unmatched-${torrent.id}`}
      className="list-row items-center gap-3 px-3 sm:px-4 py-2.5 hover:bg-base-300/40 transition-colors"
    >
      <div className="list-col-grow min-w-0">
        <div className="font-medium text-sm truncate">{torrent.title}</div>
        {torrent.parsed_title && torrent.parsed_title !== torrent.title && (
          <div className="truncate text-xs text-base-content/40">
            {t("Parsed: %{title}", { title: torrent.parsed_title })}
          </div>
        )}
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 mt-1 text-xs min-w-0 text-base-content/60">
          <span className="badge badge-xs badge-ghost">
            {torrentStatusLabel(t, torrent.status)}
          </span>
          {["downloading", "seeding"].includes(torrent.status) && (
            <span className="shrink-0 tabular-nums">{formatProgress(torrent.progress)}%</span>
          )}
          <ClientChip id={`unmatched-client-${torrent.id}`} name={torrent.client} url={clientUrl} />
          {torrent.excluded_by_policy && (
            <span title={t("This client's External torrents setting tells Mydia not to adopt it")}>
              {t("Not adopted by client setting")}
            </span>
          )}
        </div>
        {searchOpen && <TorrentMatcher torrent={torrent} matching={matching} onMatch={onMatch} />}
      </div>
      {canEdit && (
        <div className="flex items-center gap-1 shrink-0 max-sm:row-start-2 max-sm:col-span-full max-sm:justify-end max-sm:-mt-2">
          <button
            id={`unmatched-match-${torrent.id}`}
            type="button"
            className="btn btn-sm btn-outline"
            aria-label={t("Match…")}
            aria-expanded={searchOpen}
            onClick={onToggleSearch}
          >
            <HeroIcon name="magnifying-glass" className="size-4" />
            <span className="hidden sm:inline">{t("Match…")}</span>
          </button>
          {/* The client setting tells Mydia to leave these alone, so it does not offer to delete them. */}
          {!torrent.excluded_by_policy && (
            <button
              id={`unmatched-remove-${torrent.id}`}
              type="button"
              className="btn btn-sm btn-ghost btn-square text-error"
              title={t("Remove from client")}
              aria-label={t("Remove from client")}
              onClick={onRemove}
            >
              <HeroIcon name="trash" className="size-4" />
            </button>
          )}
        </div>
      )}
    </li>
  );
}

/** The library titles a torrent may belong to, and a search for any other. */
function TorrentMatcher({
  torrent,
  matching,
  onMatch,
}: {
  torrent: UnmatchedTorrent;
  matching: boolean;
  onMatch: (mediaItemId: string) => void;
}) {
  const t = useT();
  return (
    <>
      {torrent.suggestions.length > 0 && (
        <div className="mt-2">
          <span className="text-xs text-base-content/60 mb-1 block">{t("Suggestions:")}</span>
          <div className="flex flex-wrap gap-2">
            {torrent.suggestions.map((suggestion) => (
              <button
                key={suggestion.media_item_id}
                id={`adopt-${torrent.id}-${suggestion.media_item_id}`}
                type="button"
                className="btn btn-xs btn-outline btn-primary h-auto min-h-6 max-w-full whitespace-normal text-left"
                disabled={matching}
                onClick={() => onMatch(suggestion.media_item_id)}
              >
                <span className="line-clamp-2 min-w-0 break-words">{suggestion.title}</span>
                <span className="badge badge-xs ml-1 shrink-0">
                  {Math.round(suggestion.confidence * 100)}%
                </span>
              </button>
            ))}
          </div>
        </div>
      )}
      <LibrarySearchForm
        id={torrent.id}
        disabled={matching}
        onSelect={(item) => onMatch(item.id)}
      />
    </>
  );
}
