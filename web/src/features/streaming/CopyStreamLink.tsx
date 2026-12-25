import { useMutation, useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { copyText } from "../../app/clipboard";
import { useT } from "../../i18n";
import { HeroIcon } from "../library/HeroIcon";
import { Icon } from "../library/icons";

/** How long "Copied" stays up (the Elixir hook's `data-copied` flash). */
const COPIED_MS = 2_000;

async function streamLink(fileId: string): Promise<string> {
  const { data, error } = await api.POST("/api/v1/streaming/stream-link", {
    body: { media_file_id: fileId },
  });
  if (error || !data) {
    throw new Error("could not create the stream link", { cause: error });
  }
  return new URL(data.url, window.location.origin).href;
}

async function copyOrThrow(text: string): Promise<void> {
  if (!(await copyText(text))) {
    throw new Error("could not copy the stream link");
  }
}

/** A link that stays "Copied" for a moment after `copy`. */
function useCopied(): [boolean, () => void] {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) {
      return;
    }
    const timer = setTimeout(() => setCopied(false), COPIED_MS);
    return () => clearTimeout(timer);
  }, [copied]);
  return [copied, () => setCopied(true)];
}

/** The stream link itself, to open in the default video app, with a button that copies it. */
export function StreamLinkField({ fileId, name }: { fileId: string; name: string }) {
  const t = useT();
  const [copied, setCopied] = useCopied();
  const link = useQuery({
    queryKey: ["stream-link", fileId],
    queryFn: () => streamLink(fileId),
  });
  const copy = useMutation({
    mutationFn: (href: string) => copyOrThrow(href),
    onSuccess: setCopied,
  });
  const failed = link.isError || copy.isError;
  return (
    <div className="flex items-center gap-2 rounded-box bg-base-200 p-3">
      <a
        id="file-details-stream-link"
        href={link.data}
        target="_blank"
        rel="noopener"
        className="link link-primary min-w-0 flex-1 truncate font-mono text-sm"
      >
        {name}
      </a>
      <button
        type="button"
        id="file-details-copy-stream-link"
        className="btn btn-ghost btn-sm"
        disabled={!link.data}
        onClick={() => link.data && copy.mutate(link.data)}
      >
        <HeroIcon name={copied ? "check" : "clipboard-document"} className="h-4 w-4" />
        <span aria-live="polite">
          {copied ? t("Copied") : failed ? t("Could not copy the link") : t("Copy")}
        </span>
      </button>
    </div>
  );
}

/**
 * "Copy stream link": asks for a signed link to the file and puts its absolute
 * URL on the clipboard, for VLC, mpv or Infuse.
 */
export function CopyStreamLink({
  fileId,
  className = "btn btn-ghost btn-sm gap-1",
  labelClassName,
}: {
  fileId: string;
  className?: string;
  labelClassName?: string;
}) {
  const t = useT();
  const [copied, setCopied] = useCopied();
  const [failed, setFailed] = useState(false);
  const link = useMutation({
    mutationFn: async () => copyOrThrow(await streamLink(fileId)),
    onMutate: () => setFailed(false),
    onSuccess: setCopied,
    onError: () => setFailed(true),
  });
  return (
    <button
      type="button"
      id={`stream-link-${fileId}`}
      className={className}
      disabled={link.isPending}
      title={t(
        "Copy a link to paste into VLC, mpv or Infuse. Anyone with it can stream this file.",
      )}
      onClick={() => link.mutate()}
    >
      <Icon name={copied ? "check" : "link"} className="h-4 w-4" />
      <span className={labelClassName} aria-live="polite">
        {copied ? t("Copied") : failed ? t("Could not copy the link") : t("Copy stream link")}
      </span>
    </button>
  );
}
