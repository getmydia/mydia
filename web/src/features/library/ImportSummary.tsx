import { useInfiniteQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { api } from "../../api/client";
import { useT } from "../../i18n";
import { Icon } from "./icons";
import { type ImportRun, importKey } from "./importModel";

const PAGE_SIZE = 20;

/** What the last run imported on its own: how many files, and into which movies and shows. */
export function ImportSummary({ run }: { run: ImportRun }) {
  const t = useT();
  const imported = run.files_linked;
  // A run that ended early never got to some of its files, and they wait for review too.
  const left = run.status === "done" ? Math.max(0, run.files_matched - imported) : 0;
  const titlesQuery = useInfiniteQuery({
    queryKey: [...importKey, "runs", run.id, "titles"],
    initialPageParam: 0,
    queryFn: async ({ pageParam }) => {
      const { data, error } = await api.GET("/api/v1/library/import/runs/{id}/titles", {
        params: { path: { id: run.id }, query: { offset: pageParam, limit: PAGE_SIZE } },
      });
      if (error || !data) {
        throw new Error("could not load the imported titles", { cause: error });
      }
      return data;
    },
    getNextPageParam: (last, pages) =>
      pages.length * PAGE_SIZE < last.total ? pages.length * PAGE_SIZE : undefined,
    enabled: imported > 0,
  });
  const titles = titlesQuery.data?.pages.flatMap((page) => page.titles) ?? [];

  return (
    <section
      id="import-summary"
      aria-labelledby="import-summary-heading"
      className="rounded-box border border-base-200 bg-base-100 p-4 shadow-md sm:p-6"
    >
      <h2 id="import-summary-heading" className="text-lg font-bold">
        {t("Imported automatically")}
      </h2>
      <p className="mt-1 text-sm text-base-content/70">
        {run.files_matched === 0
          ? t("The last scan found no new files.")
          : t.nt(
              "The last scan imported %{count} file.",
              "The last scan imported %{count} files.",
              imported,
            )}
        {left > 0 && (
          <>
            {" "}
            {t.nt(
              "%{count} file was left for review.",
              "%{count} files were left for review.",
              left,
            )}
          </>
        )}
      </p>

      {titlesQuery.isError && (
        <p role="alert" className="mt-3 text-sm text-error">
          {t("Could not load the list of imported titles.")}
        </p>
      )}
      {titlesQuery.isLoading && (
        <span className="loading loading-spinner loading-sm mt-3" aria-hidden="true" />
      )}
      {titles.length > 0 && (
        <ul className="mt-3 divide-y divide-base-200">
          {titles.map((title) => (
            <li key={title.media_item_id} className="flex items-center gap-3 py-2">
              <Icon
                name={title.media_type === "movie" ? "film" : "tv"}
                className="h-4 w-4 shrink-0 opacity-50"
              />
              <Link
                to="/media/$id"
                params={{ id: title.media_item_id }}
                className="link-hover min-w-0 flex-1 truncate text-sm font-medium"
              >
                {title.year ? `${title.title} (${title.year})` : title.title}
              </Link>
              <span className="badge badge-ghost badge-sm shrink-0">
                {t.nt("%{count} file", "%{count} files", title.files)}
              </span>
            </li>
          ))}
        </ul>
      )}
      {titlesQuery.hasNextPage && (
        <button
          type="button"
          className="btn btn-ghost btn-sm mt-2"
          disabled={titlesQuery.isFetchingNextPage}
          onClick={() => void titlesQuery.fetchNextPage()}
        >
          {t("Show more")}
        </button>
      )}
    </section>
  );
}
