import { queryOptions, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { api } from "../api/client";
import { HeroIcon } from "../components/HeroIcon";
import { useT } from "../i18n";

/** The unread release notes (`UserAuth.changelog_notice_for/2`); null when all are read. */
export const changelogNoticeQuery = queryOptions({
  queryKey: ["system", "changelog-notice"],
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/system/changelog/notice");
    if (error || data === undefined) {
      throw new Error("could not load the changelog notice", { cause: error });
    }
    return data;
  },
  staleTime: 5 * 60_000,
});

/** The notice for the page at `pathname`: opening What's new reads the notes, so it never shows there. */
export function useChangelogNotice(pathname: string) {
  const reading = pathname === "/changelog";
  const { data } = useQuery({ ...changelogNoticeQuery, enabled: !reading });
  return reading ? null : (data ?? null);
}

/** The "New in Mydia v..." banner of `Layouts.app/1`, above the page while release notes are unread. */
export function ChangelogBanner({
  notice,
}: {
  notice: { version: string; older_count: number } | null;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const dismiss = useMutation({
    mutationFn: async () => {
      const { error } = await api.POST("/api/v1/system/changelog/seen");
      if (error) {
        throw new Error("could not dismiss the changelog notice", { cause: error });
      }
    },
    onSuccess: () => queryClient.setQueryData(changelogNoticeQuery.queryKey, null),
  });
  if (!notice) {
    return null;
  }
  return (
    <div
      id="changelog-banner"
      className="alert alert-info mb-4 sm:mb-6 flex flex-col sm:flex-row sm:items-center gap-3"
    >
      <div className="flex items-center gap-2 flex-1">
        <HeroIcon name="hero-sparkles" className="w-5 h-5 shrink-0" />
        <span>
          {t("New in Mydia v%{version}", { version: notice.version })}{" "}
          {notice.older_count > 0 && (
            <span className="opacity-70">
              {t.nt(
                "and %{count} earlier release",
                "and %{count} earlier releases",
                notice.older_count,
                { count: notice.older_count },
              )}
            </span>
          )}
        </span>
      </div>
      <div className="flex items-center gap-2">
        <Link to="/changelog" className="btn btn-sm btn-neutral">
          {t("See what's new")}
        </Link>
        <button
          id="changelog-dismiss"
          type="button"
          className="btn btn-sm btn-ghost btn-square"
          aria-label={t("Dismiss")}
          disabled={dismiss.isPending}
          onClick={() => dismiss.mutate()}
        >
          <HeroIcon name="hero-x-mark" className="w-4 h-4" />
        </button>
      </div>
    </div>
  );
}
