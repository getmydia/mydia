import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { type Flash, Modal, check } from "../accounts/adminUi";

type Theme = components["schemas"]["CustomThemeBody"];

export function ThemesSection({ onFlash }: { onFlash: (flash: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const [importOpen, setImportOpen] = useState(false);
  const [renameTheme, setRenameTheme] = useState<Theme | null>(null);
  const [confirmDelete, setConfirmDelete] = useState<Theme | null>(null);

  const themes = useQuery({
    queryKey: ["admin", "themes"] as const,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/accounts/themes");
      if (error || !data) throw new Error("could not load themes", { cause: error });
      return data;
    },
  });

  const refresh = () => queryClient.invalidateQueries({ queryKey: ["admin", "themes"] });
  const rows = themes.data ?? [];

  const remove = useMutation({
    mutationFn: async (theme: Theme) => {
      const { error, response } = await api.DELETE("/api/v1/accounts/themes/{id}", {
        params: { path: { id: theme.id } },
      });
      check(response.ok, error);
    },
    onSuccess: () => {
      setConfirmDelete(null);
      onFlash({ kind: "info", text: t("Theme deleted.") });
      void refresh();
    },
    onError: () => {
      setConfirmDelete(null);
      onFlash({ kind: "error", text: t("Failed to delete theme") });
      void refresh();
    },
  });

  return (
    <section id="themes-section" aria-labelledby="themes-section-title" className="space-y-2">
      <div className="flex items-center justify-between">
        <h2 id="themes-section-title" className="text-xl font-semibold">
          {t("Themes")}
        </h2>
        <button
          id="import-theme"
          type="button"
          className="btn btn-sm btn-primary"
          onClick={() => setImportOpen(true)}
        >
          {t("Import Theme")}
        </button>
      </div>
      <div className="divide-y divide-base-300 rounded-box bg-base-200">
        {themes.data && rows.length === 0 && (
          <p id="themes-empty" className="p-4 text-base-content/70">
            {t("No custom themes")}
          </p>
        )}
        {rows.map((theme) => (
          <div key={theme.id} data-theme-row={theme.id} className="flex flex-wrap items-center justify-between gap-3 p-4">
            <div className="min-w-0">
              <div className="font-medium">
                {theme.label}{" "}
                <span className="badge badge-ghost badge-xs">{theme.scheme}</span>
              </div>
              <div className="font-mono text-xs text-base-content/50">{theme.slug}</div>
            </div>
            <div className="flex gap-1">
              <a
                className="btn btn-ghost btn-xs"
                href={`/admin/themes/${theme.slug}/export.css`}
              >
                {t("Export")}
              </a>
              <button type="button" className="btn btn-ghost btn-xs" onClick={() => setRenameTheme(theme)}>
                {t("Rename")}
              </button>
              <button
                type="button"
                className="btn btn-ghost btn-xs text-error"
                disabled={remove.isPending}
                onClick={() => setConfirmDelete(theme)}
              >
                {t("Delete")}
              </button>
            </div>
          </div>
        ))}
      </div>

      {importOpen && (
        <ImportThemeModal
          onClose={() => setImportOpen(false)}
          onDone={() => {
            setImportOpen(false);
            onFlash({ kind: "info", text: t("Theme imported.") });
            void refresh();
          }}
        />
      )}
      {renameTheme && (
        <RenameThemeModal
          theme={renameTheme}
          onClose={() => setRenameTheme(null)}
          onDone={() => {
            setRenameTheme(null);
            onFlash({ kind: "info", text: t("Theme renamed.") });
            void refresh();
          }}
        />
      )}
      {confirmDelete && (
        <Modal id="delete-theme" title={t("Delete Theme")} onClose={() => setConfirmDelete(null)}>
          <p className="mb-4">
            {t("Delete the custom theme %{name}?", { name: confirmDelete.label })}
          </p>
          <div className="modal-action">
            <button type="button" className="btn" onClick={() => setConfirmDelete(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={remove.isPending}
              onClick={() => remove.mutate(confirmDelete)}
            >
              {t("Delete")}
            </button>
          </div>
        </Modal>
      )}
    </section>
  );
}

function ImportThemeModal({ onClose, onDone }: { onClose: () => void; onDone: () => void }) {
  const t = useT();
  const [css, setCss] = useState("");
  const [replace, setReplace] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const create = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.POST("/api/v1/accounts/themes", {
        body: { css, replace },
      });
      check(response.ok, error);
    },
    onSuccess: onDone,
    onError: (err: Error) => setError(err.message || t("An error occurred")),
  });
  return (
    <Modal id="import-theme-modal" title={t("Import Theme")} onClose={onClose}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          setError(null);
          create.mutate();
        }}
      >
        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Theme CSS")}</span>
          <textarea
            className="textarea textarea-bordered h-48 w-full font-mono text-xs"
            aria-label={t("Theme CSS")}
            value={css}
            onChange={(e) => setCss(e.target.value)}
          />
        </label>
        <label className="mt-3 flex items-center gap-2">
          <input
            type="checkbox"
            className="checkbox checkbox-sm"
            checked={replace}
            onChange={(e) => setReplace(e.target.checked)}
          />
          <span className="text-sm">{t("Replace an existing theme with the same name")}</span>
        </label>
        {error && (
          <div role="alert" className="alert alert-error mt-3 text-sm">
            <span>{error}</span>
          </div>
        )}
        <div className="modal-action">
          <button type="button" className="btn" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={create.isPending || css.trim() === ""}>
            {t("Import")}
          </button>
        </div>
      </form>
    </Modal>
  );
}

function RenameThemeModal({
  theme,
  onClose,
  onDone,
}: {
  theme: Theme;
  onClose: () => void;
  onDone: () => void;
}) {
  const t = useT();
  const [label, setLabel] = useState(theme.label);
  const [error, setError] = useState<string | null>(null);
  const rename = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.PATCH("/api/v1/accounts/themes/{id}", {
        params: { path: { id: theme.id } },
        body: { label },
      });
      check(response.ok, error);
    },
    onSuccess: onDone,
    onError: (err: Error) => setError(err.message || t("An error occurred")),
  });
  return (
    <Modal id="rename-theme" title={t("Rename Theme")} subtitle={theme.slug} onClose={onClose}>
      <form
        onSubmit={(e) => {
          e.preventDefault();
          setError(null);
          rename.mutate();
        }}
      >
        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Theme name")}</span>
          <input
            className="input input-bordered w-full"
            value={label}
            onChange={(e) => setLabel(e.target.value)}
          />
        </label>
        {error && (
          <div role="alert" className="alert alert-error mt-3 text-sm">
            <span>{error}</span>
          </div>
        )}
        <div className="modal-action">
          <button type="button" className="btn" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={rename.isPending}>
            {t("Save")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
