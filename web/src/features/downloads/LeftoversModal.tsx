import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { errorText, Modal } from "../accounts/adminUi";
import { deleteLeftovers, downloadsKeys, type Leftovers, leftoversQuery } from "./api";
import { formatFileSize } from "./format";
import { HeroIcon } from "./heroIcons";

/** Bytes on disk, and how many of them deleting frees when a hardlink keeps some. */
type Sized = { size: number; reclaimable: number };

/** What the built-in client's folder holds that the library does not need, with delete. */
export function LeftoversModal({
  onClose,
  onFlash,
}: {
  onClose: () => void;
  onFlash: (flash: Flash) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const query = useQuery(leftoversQuery());
  const [torrents, setTorrents] = useState<ReadonlySet<string>>(new Set());
  const [files, setFiles] = useState<ReadonlySet<string>>(new Set());

  const data = query.data;
  // Only what the list still shows: a refresh can drop a ticked one.
  const chosenTorrents = data?.torrents.filter((torrent) => torrents.has(torrent.id)) ?? [];
  const chosenFiles = data?.files.filter((file) => files.has(file.name)) ?? [];

  const remove = useMutation({
    mutationFn: () =>
      deleteLeftovers(
        chosenTorrents.map((torrent) => torrent.id),
        chosenFiles.map((file) => file.name),
      ),
    onSuccess: (deleted) => {
      const count = deleted.torrents + deleted.files;
      if (deleted.failed.length > 0) {
        onFlash({
          kind: "error",
          text: t("Could not delete: %{names}", { names: deleted.failed.join(", ") }),
        });
      } else {
        onFlash({
          kind: "info",
          text: t.nt("Deleting %{count} leftover", "Deleting %{count} leftovers", count),
        });
      }
      onClose();
    },
    onError: (e) =>
      onFlash({ kind: "error", text: errorText(e, t("The leftovers could not be deleted")) }),
    onSettled: () => queryClient.invalidateQueries({ queryKey: downloadsKeys.all }),
  });

  const chosen = [...chosenTorrents, ...chosenFiles];
  const mustSeed = chosenTorrents.some((torrent) => torrent.must_seed);
  const freed = chosen.reduce((sum, item) => sum + item.reclaimable, 0);

  return (
    <Modal id="leftovers-modal" title={t("Leftover downloads")} onClose={onClose}>
      <p className="text-sm text-base-content/70">
        {t(
          "Files the built-in client keeps that your library does not use. Deleting them never touches a file in your library.",
        )}
      </p>
      {query.isPending && (
        <div className="flex justify-center py-8">
          <span className="loading loading-spinner" role="status" aria-label={t("Loading…")} />
        </div>
      )}
      {query.isError && (
        <p id="leftovers-error" role="alert" className="alert alert-error alert-soft mt-4 text-sm">
          {errorText(query.error, t("The download folder could not be read"))}
        </p>
      )}
      {data && (
        <Lists
          data={data}
          torrents={torrents}
          files={files}
          onTorrents={setTorrents}
          onFiles={setFiles}
        />
      )}
      {mustSeed && (
        <p
          id="leftovers-seeding-warning"
          role="alert"
          className="alert alert-warning alert-soft mt-4 text-sm"
        >
          {t(
            "A tracker still asks for seeding on some of these. Removing them now risks a hit-and-run.",
          )}
        </p>
      )}
      <div className="modal-action flex-wrap items-center">
        {chosen.length > 0 && (
          <span
            id="leftovers-freed"
            className="mr-auto w-full text-sm text-base-content/70 sm:w-auto"
          >
            {t("Frees %{size}", { size: formatFileSize(freed) })}
          </span>
        )}
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Cancel")}
        </button>
        <button
          id="leftovers-delete"
          type="button"
          className="btn btn-error"
          disabled={chosen.length === 0 || remove.isPending}
          onClick={() => remove.mutate()}
        >
          <HeroIcon name="trash" className="size-4" /> {t("Delete permanently")}
        </button>
      </div>
    </Modal>
  );
}

function Lists({
  data,
  torrents,
  files,
  onTorrents,
  onFiles,
}: {
  data: Leftovers;
  torrents: ReadonlySet<string>;
  files: ReadonlySet<string>;
  onTorrents: (chosen: ReadonlySet<string>) => void;
  onFiles: (chosen: ReadonlySet<string>) => void;
}) {
  const t = useT();
  return (
    <div className="mt-4 space-y-5">
      {data.torrents.length === 0 && data.files.length === 0 && !data.shared_with && (
        <p id="leftovers-empty" className="text-base-content/70">
          {t("Nothing is left over.")}
        </p>
      )}
      <Group
        id="leftovers-torrents"
        title={t("Torrents")}
        note={t("Still in the client, but no file in your library comes from them.")}
        rows={data.torrents.map((torrent) => ({ ...torrent, key: torrent.id }))}
        chosen={torrents}
        onChange={onTorrents}
      />
      <Group
        id="leftovers-files"
        title={t("Other files")}
        note={t("In %{path}, but not part of any torrent in the client.", { path: data.path })}
        rows={data.files.map((file) => ({
          ...file,
          key: file.name,
          title: file.folder ? `${file.name}/` : file.name,
        }))}
        chosen={files}
        onChange={onFiles}
      />
      {data.shared_with && (
        <p id="leftovers-shared" className="text-sm text-base-content/70">
          {t(
            "Files without a torrent are not listed, because %{name} uses the download folder too.",
            { name: data.shared_with },
          )}
        </p>
      )}
    </div>
  );
}

function Group({
  id,
  title,
  note,
  rows,
  chosen,
  onChange,
}: {
  id: string;
  title: string;
  note: string;
  rows: (Sized & { key: string; title: string; must_seed?: boolean })[];
  chosen: ReadonlySet<string>;
  onChange: (chosen: ReadonlySet<string>) => void;
}) {
  const t = useT();
  if (rows.length === 0) {
    return null;
  }
  const all = rows.every((row) => chosen.has(row.key));
  const toggle = (key: string) => {
    const next = new Set(chosen);
    if (!next.delete(key)) {
      next.add(key);
    }
    onChange(next);
  };
  return (
    <section id={id}>
      <label className="flex cursor-pointer items-center gap-3">
        <input
          type="checkbox"
          className="checkbox checkbox-sm"
          checked={all}
          onChange={() => onChange(new Set(all ? [] : rows.map((row) => row.key)))}
        />
        <span className="font-medium">{title}</span>
        <span className="ml-auto text-sm text-base-content/70">
          {formatFileSize(rows.reduce((sum, row) => sum + row.size, 0))}
        </span>
      </label>
      <p className="mt-1 text-sm text-base-content/60 break-words">{note}</p>
      <ul className="mt-2 max-h-64 divide-y divide-base-300 overflow-y-auto rounded-box border border-base-300">
        {rows.map((row) => (
          <li key={row.key}>
            <label className="flex cursor-pointer items-start gap-3 p-2.5">
              <input
                type="checkbox"
                className="checkbox checkbox-sm mt-0.5"
                checked={chosen.has(row.key)}
                onChange={() => toggle(row.key)}
              />
              <span className="min-w-0 flex-1 text-sm break-words">
                {row.title}
                {row.must_seed && (
                  <span className="badge badge-warning badge-soft badge-xs ml-2">
                    {t("Must seed")}
                  </span>
                )}
                {row.reclaimable < row.size && (
                  <span className="block text-xs text-base-content/60">
                    {t("Hardlinked elsewhere, frees %{size}", {
                      size: formatFileSize(row.reclaimable),
                    })}
                  </span>
                )}
              </span>
              <span className="shrink-0 text-sm text-base-content/70">
                {formatFileSize(row.size)}
              </span>
            </label>
          </li>
        ))}
      </ul>
    </section>
  );
}
