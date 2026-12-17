import { useQuery } from "@tanstack/react-query";
import { useEffect } from "react";
import { api } from "../../api/client";
import { useT } from "../../i18n";

export function ChangelogPage() {
  const t = useT();
  const changelog = useQuery({
    queryKey: ["system", "changelog"] as const,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/system/changelog");
      if (error || !data) throw new Error("could not load the changelog", { cause: error });
      return data;
    },
  });

  useEffect(() => {
    document.title = `${t("Changelog")} · Mydia`;
  }, [t]);

  const entries = changelog.data?.entries ?? [];
  const unseen = entries.filter((e) => e.unseen).length;

  return (
    <div id="changelog-page" className="mx-auto max-w-3xl space-y-6">
      <div>
        <h1 className="text-3xl font-bold">{t("Changelog")}</h1>
        <p className="mt-1 text-base-content/70">{t("What's new in Mydia.")}</p>
      </div>

      {changelog.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {entries.map((entry) => (
        <article
          key={entry.version}
          id={`release-${entry.version}`}
          className="card bg-base-100 shadow-sm"
        >
          <div className="card-body">
            <div className="flex items-center gap-2">
              <h2 className="card-title">{entry.version}</h2>
              {entry.unseen && (
                <span className="badge badge-primary badge-sm">{t("New")}</span>
              )}
            </div>
            <div
              className="prose prose-sm max-w-none text-base-content/80"
              // The server renders the bundled Markdown subset to escaped HTML.
              dangerouslySetInnerHTML={{ __html: entry.html }}
            />
          </div>
        </article>
      ))}

      {changelog.data && entries.length === 0 && (
        <p className="text-base-content/70">{t("No release notes yet.")}</p>
      )}

      {unseen > 0 && (
        <p className="sr-only" aria-live="polite">
          {t.nt("%{count} unseen release", "%{count} unseen releases", unseen)}
        </p>
      )}
    </div>
  );
}
