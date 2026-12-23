import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { HeroIcon } from "../accounts/kit";
import { errorMessage } from "../accounts/messages";
import { classifyLibraryError, libraryPathsKey } from "../settings/LibraryPathsPage";
import { StepFrame, type StepProps } from "./StepFrame";

type LibraryPath = components["schemas"]["LibraryPath"];
type Type = "movies" | "series";
type Row = { path: string; added: boolean; error?: string };

/** The first libraries: a movies folder, a TV folder, or both. */
export function LibraryStep({ nav }: StepProps) {
  const t = useT();
  const queryClient = useQueryClient();
  // What this step added before (the person came Back) is shown, not added again.
  const [rows, setRows] = useState<Record<Type, Row>>(() => {
    const existing = queryClient.getQueryData<LibraryPath[]>(libraryPathsKey) ?? [];
    const row = (type: Type): Row => {
      const found = existing.find((lp) => lp.type === type);
      return { path: found?.path ?? "", added: !!found };
    };
    return { movies: row("movies"), series: row("series") };
  });
  const [general, setGeneral] = useState<string | null>(null);
  const create = useMutation({
    mutationFn: (body: { path: string; type: Type }) =>
      api.POST("/api/v1/settings/library-paths", { body }),
  });
  const update = (type: Type, row: Partial<Row>) =>
    setRows((r) => ({ ...r, [type]: { ...r[type], ...row } }));

  async function add(type: Type): Promise<boolean> {
    const path = rows[type].path.trim();
    if (rows[type].added || path === "") {
      return true;
    }
    const { data, error } = await create.mutateAsync({ path, type });
    if (!data) {
      const failure = classifyLibraryError(t, new Error(errorMessage(error) ?? ""));
      if (failure.fields.path) {
        update(type, { error: failure.fields.path });
      } else {
        setGeneral(failure.general ?? Object.values(failure.fields)[0] ?? null);
      }
      return false;
    }
    update(type, { path: data.path, added: true });
    queryClient.setQueryData<LibraryPath[]>(libraryPathsKey, (l) => [...(l ?? []), data]);
    void queryClient.invalidateQueries({ queryKey: libraryPathsKey });
    return true;
  }

  const fields: { type: Type; label: string; icon: string; placeholder: string }[] = [
    { type: "movies", label: t("Movies folder"), icon: "film", placeholder: "/media/movies" },
    { type: "series", label: t("TV folder"), icon: "tv", placeholder: "/media/tv" },
  ];

  return (
    <StepFrame
      nav={nav}
      title={t("Add your library")}
      intro={t(
        "Where are your movies and TV shows? Enter each folder as the server sees it. One is enough, and you can add more later.",
      )}
      onContinue={async () => {
        setGeneral(null);
        setRows((r) => ({
          movies: { ...r.movies, error: undefined },
          series: { ...r.series, error: undefined },
        }));
        // Both are tried, so one refusal does not hide the other.
        const movies = await add("movies");
        const series = await add("series");
        return movies && series;
      }}
    >
      <div className="space-y-5">
        {fields.map(({ type, label, icon, placeholder }) => {
          const row = rows[type];
          return (
            <div key={type}>
              <label htmlFor={`welcome-${type}`} className="mb-1 flex items-center gap-2">
                <HeroIcon name={icon} className="size-4" />
                <span className="text-sm font-medium">{label}</span>
              </label>
              <div className="flex items-center gap-3">
                <input
                  id={`welcome-${type}`}
                  type="text"
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  className={`input w-full font-mono ${row.error ? "input-error" : ""}`}
                  value={row.path}
                  placeholder={placeholder}
                  disabled={row.added}
                  readOnly={create.isPending}
                  aria-invalid={!!row.error}
                  aria-describedby={row.error ? `welcome-${type}-error` : undefined}
                  onChange={(e) => update(type, { path: e.target.value, error: undefined })}
                />
                {row.added && (
                  <span className="flex shrink-0 items-center gap-1 text-sm text-success">
                    <HeroIcon name="check-circle" className="size-5" /> {t("Added")}
                  </span>
                )}
              </div>
              {row.error && (
                <p id={`welcome-${type}-error`} role="alert" className="mt-1 text-sm text-error">
                  {row.error}
                </p>
              )}
            </div>
          );
        })}
        {general && (
          <div role="alert" className="alert alert-error">
            <span>{general}</span>
          </div>
        )}
      </div>
    </StepFrame>
  );
}
