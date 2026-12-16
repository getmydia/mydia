import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import {
  type CustomFormat,
  type PatternTestResult,
  createCustomFormat,
  customFormatsKey,
  customFormatsQuery,
  deleteCustomFormat,
  scoreRelease,
  updateCustomFormat,
} from "./api";

function rowDescriptor(t: ReturnType<typeof useT>, format: CustomFormat): string {
  if (format.patterns.length === 0) return format.description ?? t("No patterns");
  return format.patterns.join("  ");
}

function splitPatterns(text: string): string[] {
  return text
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

export function CustomFormatsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const formats = useQuery(customFormatsQuery);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [editing, setEditing] = useState<CustomFormat | "new" | null>(null);
  const [deleting, setDeleting] = useState<CustomFormat | null>(null);

  useEffect(() => {
    document.title = `${t("Custom Formats")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: customFormatsKey });

  const resetMutation = useMutation({
    mutationFn: (slug: string) => deleteCustomFormat(slug),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Format reset to the shipped definition") });
      void refresh();
    },
    onError: (e) => {
      const msg = e instanceof ApiFailure && e.message ? e.message : t("An error occurred");
      setFlash({ kind: "error", text: msg });
    },
  });

  const deleteMutation = useMutation({
    mutationFn: (format: CustomFormat) => deleteCustomFormat(format.id ?? format.slug),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Format deleted") });
      setDeleting(null);
      void refresh();
    },
    onError: (e) => {
      const msg = e instanceof ApiFailure && e.message ? e.message : t("An error occurred");
      setFlash({ kind: "error", text: msg });
      setDeleting(null);
    },
  });

  return (
    <div className="space-y-4 p-4">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <h1 className="text-3xl font-bold">{t("Custom Formats")}</h1>
        <button
          id="custom-format-new"
          type="button"
          className="btn btn-sm btn-primary"
          onClick={() => setEditing("new")}
        >
          {t("New")}
        </button>
      </div>

      <FlashBanner flash={flash} />

      {formats.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}

      {formats.data && formats.data.length === 0 && (
        <p className="text-base-content/70">{t("No custom formats yet.")}</p>
      )}

      <ul className="divide-y divide-base-300 rounded-box bg-base-200" id="custom-formats">
        {formats.data?.map((format) => (
          <li
            key={format.slug}
            id={`custom-format-row-${format.slug}`}
            className="flex flex-wrap items-center justify-between gap-2 p-4"
          >
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2 font-semibold">
                <span>{format.name}</span>
                {format.builtin && <span className="badge badge-sm badge-outline">{t("Built-in")}</span>}
                {format.overridden && (
                  <span className="badge badge-sm badge-outline badge-warning">{t("Edited")}</span>
                )}
              </div>
              <div className="truncate font-mono text-sm text-base-content/70">
                {rowDescriptor(t, format)}
              </div>
            </div>

            <div className="flex items-center gap-2">
              <button
                id={`custom-format-edit-${format.slug}`}
                type="button"
                className="btn btn-ghost btn-sm"
                onClick={() => setEditing(format)}
              >
                {t("Edit")}
              </button>
              {format.builtin ? (
                <button
                  id={`custom-format-reset-${format.slug}`}
                  type="button"
                  className="btn btn-ghost btn-sm"
                  disabled={!format.overridden || resetMutation.isPending}
                  title={format.overridden ? t("Reset to the shipped definition") : t("Not modified")}
                  onClick={() => resetMutation.mutate(format.slug)}
                >
                  {t("Reset")}
                </button>
              ) : (
                <button
                  id={`custom-format-delete-${format.slug}`}
                  type="button"
                  className="btn btn-ghost btn-sm text-error"
                  onClick={() => setDeleting(format)}
                >
                  {t("Delete")}
                </button>
              )}
            </div>
          </li>
        ))}
      </ul>

      {editing && (
        <CustomFormatModal
          existing={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            setFlash({ kind: "info", text: t("Format saved") });
            void refresh();
          }}
        />
      )}

      {deleting && (
        <Modal
          id="custom-format-delete"
          title={t("Delete %{name}?", { name: deleting.name })}
          onClose={() => setDeleting(null)}
        >
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setDeleting(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={deleteMutation.isPending}
              onClick={() => deleteMutation.mutate(deleting)}
            >
              {t("Delete")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}

function CustomFormatModal({
  existing,
  onClose,
  onSaved,
}: {
  existing: CustomFormat | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const isBuiltin = existing?.builtin ?? false;
  const [name, setName] = useState(existing?.name ?? "");
  const [description, setDescription] = useState(existing?.description ?? "");
  const [patternsText, setPatternsText] = useState(existing ? existing.patterns.join("\n") : "");
  const [testTitle, setTestTitle] = useState("");
  const [testResults, setTestResults] = useState<PatternTestResult[]>([]);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  const testMutation = useMutation({
    mutationFn: async ({ title, patterns }: { title: string; patterns: string[] }) => {
      if (!title.trim() || patterns.length === 0) return [];
      const res = await scoreRelease({ release_name: title, patterns });
      return res.pattern_results ?? [];
    },
    onSuccess: (results) => setTestResults(results),
  });

  const saveMutation = useMutation({
    mutationFn: async () => {
      const patterns = splitPatterns(patternsText);
      if (existing) {
        return updateCustomFormat(existing.id ?? existing.slug, {
          ...(isBuiltin ? {} : { name }),
          description,
          patterns,
        });
      }
      return createCustomFormat({
        name,
        description: description.trim() === "" ? null : description.trim(),
        patterns,
      });
    },
    onSuccess: onSaved,
    onError: (e) => {
      setErrorMsg(e instanceof ApiFailure && e.message ? e.message : t("An error occurred"));
    },
  });

  const runTest = (nextTitle: string, nextPatternsText: string) => {
    const patterns = splitPatterns(nextPatternsText);
    if (!nextTitle.trim() || patterns.length === 0) {
      setTestResults([]);
      return;
    }
    testMutation.mutate({ title: nextTitle, patterns });
  };

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    setErrorMsg(null);
    saveMutation.mutate();
  };

  return (
    <Modal
      id="custom-format-modal"
      title={existing ? t("Edit %{name}", { name: existing.name }) : t("New Format")}
      subtitle={
        existing
          ? t("Update its patterns. Scores are set per quality profile.")
          : t("Match release titles by regex. Scores are set per quality profile.")
      }
      onClose={onClose}
    >
      {errorMsg && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{errorMsg}</span>
        </div>
      )}

      <form id="custom-format-form" onSubmit={onSubmit} noValidate className="space-y-4">
        <div>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Name")}</span>
            <input
              type="text"
              className="input input-bordered w-full"
              value={name}
              disabled={isBuiltin}
              onChange={(e) => setName(e.target.value)}
            />
          </label>
          {isBuiltin && (
            <p className="mt-1 text-xs text-base-content/60">
              {t("Built-in names are fixed. Saving stores a local override of the shipped definition.")}
            </p>
          )}
        </div>

        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Description")}</span>
          <input
            type="text"
            className="input input-bordered w-full"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
          />
        </label>

        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Patterns (one per line)")}</span>
          <textarea
            className="textarea textarea-bordered w-full font-mono"
            rows={5}
            value={patternsText}
            onChange={(e) => {
              const next = e.target.value;
              setPatternsText(next);
              runTest(testTitle, next);
            }}
          />
        </label>

        <div className="divider my-2 text-xs text-base-content/40">{t("Test against a release title")}</div>

        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Paste a release title")}</span>
          <input
            id="custom-format-test-input"
            type="text"
            className="input input-bordered w-full"
            placeholder="Film.2024.VFF.1080p.WEB-DL.x264-GROUP"
            value={testTitle}
            onChange={(e) => {
              const next = e.target.value;
              setTestTitle(next);
              runTest(next, patternsText);
            }}
          />
        </label>

        {testResults.length > 0 && (
          <ul className="space-y-1 text-sm">
            {testResults.map((r, idx) => (
              <li key={`${r.pattern}-${idx}`} className="flex items-center gap-2 font-mono">
                {r.status === "match" && (
                  <span className="custom-format-test-match badge badge-success badge-sm">{t("Match")}</span>
                )}
                {r.status === "miss" && (
                  <span className="badge badge-ghost badge-sm">{t("Miss")}</span>
                )}
                {r.status === "error" && (
                  <span className="badge badge-error badge-sm">{r.message}</span>
                )}
                <span>{r.pattern}</span>
              </li>
            ))}
          </ul>
        )}

        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={saveMutation.isPending}>
            {existing ? t("Save Changes") : t("Add Format")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
