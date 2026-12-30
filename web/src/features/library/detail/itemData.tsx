import { createContext, type ReactNode, useContext, useMemo, useState } from "react";
import { useShellFlags } from "../../../app/navData";
import type { DownloadSummary, ItemDownload } from "./downloads";
import { useItemDownloads } from "./downloads";
import { FindFileModal } from "./FindFileModal";
import type { Detail, Episode, MediaFile } from "./model";
import { type Resolution, type Transcode, useTranscodes } from "./Transcodes";

type ItemData = {
  downloads: ItemDownload[];
  /** What is still downloading, if anything. */
  summary: DownloadSummary | null;
  transcodes: Transcode[];
  startTranscode?: (job: { file: MediaFile; resolution: Resolution }) => void;
  cancelTranscode?: (job: Transcode) => void;
  /** Look on disk for a file for the movie, or for one episode. */
  findFile?: (episode?: Episode) => void;
};

const Context = createContext<ItemData>({ downloads: [], summary: null, transcodes: [] });

/** What the rows of a detail page need to know of its item's downloads and transcodes. */
export const useItemData = () => useContext(Context);

/** Gives a detail page its item's downloads and transcodes, and the "Find file" dialog. */
export function ItemDataProvider({
  item,
  canEdit,
  children,
}: {
  item: Detail;
  canEdit: boolean;
  children: ReactNode;
}) {
  const { downloads, summary } = useItemDownloads(item);
  const hasFiles =
    item.files.length > 0 || item.seasons.some((s) => s.episodes.some((e) => e.files.length > 0));
  // Transcodes are only played, or downloaded, by the player.
  const { player_enabled } = useShellFlags();
  const { transcodes, start, cancel } = useTranscodes(item.id, hasFiles && player_enabled);
  const [finding, setFinding] = useState<{ episode?: Episode } | null>(null);
  const data = useMemo<ItemData>(
    () => ({
      downloads,
      summary,
      transcodes,
      ...(canEdit && {
        ...(player_enabled && { startTranscode: start, cancelTranscode: cancel }),
        findFile: (episode) => setFinding({ episode }),
      }),
    }),
    [downloads, summary, transcodes, canEdit, player_enabled, start, cancel],
  );
  return (
    <Context.Provider value={data}>
      {children}
      {finding && (
        <FindFileModal item={item} episode={finding.episode} onClose={() => setFinding(null)} />
      )}
    </Context.Provider>
  );
}
