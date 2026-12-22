import { useMutation } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { api } from "../../api/client";
import { useT } from "../../i18n";
import { Icon } from "../library/icons";

/** How long "Copied" stays up (the Elixir hook's `data-copied` flash). */
const COPIED_MS = 2_000;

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
  const [copied, setCopied] = useState(false);
  const [failed, setFailed] = useState(false);
  const link = useMutation({
    mutationFn: async () => {
      const { data, error } = await api.POST("/api/v1/streaming/stream-link", {
        body: { media_file_id: fileId },
      });
      if (error || !data) {
        throw new Error("could not create the stream link", { cause: error });
      }
      await navigator.clipboard.writeText(new URL(data.url, window.location.origin).href);
    },
    onMutate: () => setFailed(false),
    onSuccess: () => setCopied(true),
    onError: () => setFailed(true),
  });
  useEffect(() => {
    if (!copied) {
      return;
    }
    const timer = setTimeout(() => setCopied(false), COPIED_MS);
    return () => clearTimeout(timer);
  }, [copied]);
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
