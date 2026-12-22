import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { api } from "../../api/client";
import { changelogNoticeQuery } from "../../app/changelogNotice";
import { useT } from "../../i18n";
import { Icon } from "./icons";

/** Elixir's `.changelog-body` rules (assets/css/app.css), as scoped utilities on the rendered notes. */
const BODY =
  "changelog-body px-5 pb-5 " +
  "[&_h1]:mt-6 [&_h1]:mb-2 [&_h1]:text-xl [&_h1]:font-bold [&_h2]:mt-6 [&_h2]:mb-2 [&_h2]:text-xl [&_h2]:font-bold " +
  "[&_h3]:mt-5 [&_h3]:mb-2 [&_h3]:text-[1.1rem] [&_h3]:font-semibold " +
  "[&_p]:mb-3 [&_p]:leading-[1.65] " +
  "[&_ul]:mb-3 [&_ul]:list-disc [&_ul]:pl-6 [&_ol]:mb-3 [&_ol]:list-decimal [&_ol]:pl-6 " +
  "[&_li]:mb-1 [&_li]:leading-[1.6] " +
  "[&_a]:text-primary [&_a]:underline " +
  "[&_code]:rounded [&_code]:bg-base-200 [&_code]:px-[0.3rem] [&_code]:py-[0.1rem] [&_code]:text-[0.875em] " +
  "[&_pre]:mb-3 [&_pre]:overflow-x-auto [&_pre]:rounded-lg [&_pre]:bg-base-200 [&_pre]:px-4 [&_pre]:py-3 " +
  "[&_pre_code]:bg-transparent [&_pre_code]:p-0 " +
  "[&_blockquote]:mb-3 [&_blockquote]:border-l-[3px] [&_blockquote]:border-base-300 [&_blockquote]:pl-4 [&_blockquote]:opacity-85 " +
  "[&_strong]:font-semibold " +
  "[&_table]:mb-3 [&_table]:block [&_table]:w-max [&_table]:max-w-full [&_table]:overflow-x-auto [&_table]:border-collapse [&_table]:text-[0.9375rem] " +
  "[&_th]:border [&_th]:border-base-300 [&_th]:bg-base-200 [&_th]:px-2.5 [&_th]:py-1.5 [&_th]:text-left [&_th]:align-top [&_th]:font-semibold " +
  "[&_td]:border [&_td]:border-base-300 [&_td]:px-2.5 [&_td]:py-1.5 [&_td]:text-left [&_td]:align-top " +
  "[&_hr]:my-5 [&_hr]:border-0 [&_hr]:border-t [&_hr]:border-base-300";

export function ChangelogPage() {
  const t = useT();
  const changelog = useQuery({
    queryKey: ["system", "changelog"] as const,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/system/changelog");
      if (error || !data) {
        throw new Error("could not load the changelog", { cause: error });
      }
      return data;
    },
  });

  useEffect(() => {
    document.title = `${t("What's new")} · Mydia`;
  }, [t]);

  // Reading the notes marked them seen, so the shell's notice goes too.
  const queryClient = useQueryClient();
  const loaded = changelog.isSuccess;
  useEffect(() => {
    if (loaded) {
      queryClient.setQueryData(changelogNoticeQuery.queryKey, null);
    }
  }, [loaded, queryClient]);

  const entries = changelog.data?.entries ?? [];
  // Elixir opens unseen releases on the first render only; afterwards the
  // browser owns `open`, so a refetch (which reports them as seen) never shuts
  // the entry being read.
  const unseenRef = useRef<Set<string> | null>(null);
  if (unseenRef.current === null && changelog.data) {
    unseenRef.current = new Set(entries.filter((e) => e.unseen).map((e) => e.version));
  }
  const unseen = unseenRef.current ?? new Set<string>();

  return (
    <div className="max-w-3xl mx-auto">
      <div className="mb-6">
        <h1 className="text-3xl font-bold">{t("What's new")}</h1>
        <p className="text-base-content/70 mt-1">
          {t("Release notes for the version of Mydia this server is running.")}
        </p>
      </div>

      {changelog.isError && (
        <div role="alert" className="alert alert-error mb-6">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {changelog.data && entries.length === 0 && (
        <div className="alert">
          <Icon name="information-circle" className="w-5 h-5" />
          <span>{t("No release notes are bundled with this build.")}</span>
        </div>
      )}

      <div id="changelog-entries" className="space-y-3">
        {entries.map((entry) => (
          <div
            key={entry.version}
            id={`changelog-entry-${entry.version.replaceAll(".", "-")}`}
            className="card bg-base-100 shadow-sm"
          >
            <details className="changelog-entry group" open={unseen.has(entry.version)}>
              <summary className="px-5 py-4 cursor-pointer flex items-center gap-3 list-none [&::-webkit-details-marker]:hidden">
                <Icon
                  name="chevron-right"
                  className="w-4 h-4 shrink-0 opacity-60 transition-transform duration-150 group-open:rotate-90"
                />
                <h2 className="text-xl font-semibold flex-1">v{entry.version}</h2>
                {unseen.has(entry.version) && (
                  <span className="badge badge-primary">{t("New")}</span>
                )}
              </summary>
              <div
                className={BODY}
                // biome-ignore lint/security/noDangerouslySetInnerHtml: the server renders the bundled changelog Markdown to escaped HTML
                dangerouslySetInnerHTML={{ __html: entry.html }}
              />
            </details>
          </div>
        ))}
      </div>
    </div>
  );
}
