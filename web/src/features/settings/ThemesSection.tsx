import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type CSSProperties, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { check, type Flash, Modal } from "../accounts/adminUi";
import {
  AdminList,
  AdminModal,
  AdminRow,
  AdminSection,
  HeroIcon,
  RowAction,
  RowActions,
} from "../accounts/kit";

type Theme = components["schemas"]["CustomThemeBody"];

const GENERATOR_URL = "https://daisyui.com/theme-generator/";

/** The theme's own colours, set inline so the swatches work for any saved theme (`custom_theme_declarations/2`). */
function themeStyle(theme: Theme): CSSProperties {
  const style: Record<string, string> = {};
  if (theme.scheme === "light" || theme.scheme === "dark") {
    style.colorScheme = theme.scheme;
  }
  for (const [name, value] of Object.entries(theme.variables)) {
    if (name.startsWith("--") && typeof value === "string") {
      style[name] = value;
    }
  }
  return style as CSSProperties;
}

export function ThemesSection({ onFlash }: { onFlash: (flash: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const [importOpen, setImportOpen] = useState(false);
  const [renameTheme, setRenameTheme] = useState<Theme | null>(null);

  const themes = useQuery({
    queryKey: ["admin", "themes"] as const,
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/accounts/themes");
      if (error || !data) {
        throw new Error("could not load themes", { cause: error });
      }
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
      onFlash({ kind: "info", text: t("Theme deleted.") });
      void refresh();
    },
    onError: () => {
      onFlash({ kind: "error", text: t("Failed to delete theme") });
      void refresh();
    },
  });

  return (
    <>
      <AdminSection
        id="custom-themes"
        title={t("Themes")}
        icon="swatch"
        count={rows.length}
        actions={
          <button
            id="import-theme-button"
            type="button"
            className="btn btn-sm btn-primary"
            onClick={() => setImportOpen(true)}
          >
            <HeroIcon name="arrow-up-tray" className="w-4 h-4" />
            {t("Import theme")}
          </button>
        }
      >
        <p className="text-sm text-base-content/70 flex flex-wrap items-center gap-x-2 gap-y-1">
          <span>{t("Make a theme in the daisyUI theme generator, then paste its CSS here.")}</span>
          <a
            id="theme-generator-link"
            href={GENERATOR_URL}
            target="_blank"
            rel="noopener noreferrer"
            className="link link-primary inline-flex min-h-6 items-center gap-1"
          >
            {t("Open the theme generator")}
            <HeroIcon name="arrow-top-right-on-square" className="w-3.5 h-3.5" />
          </a>
        </p>
        <AdminList
          id="custom-themes-list"
          isEmpty={rows.length === 0}
          empty={t(
            "No custom themes yet. Imported themes appear in everyone's theme picker beside the built-in ones.",
          )}
        >
          {rows.map((theme) => (
            <AdminRow
              key={theme.id}
              id={`custom-theme-${theme.slug}`}
              title={
                <>
                  <span
                    id={`custom-theme-swatches-${theme.slug}`}
                    className="inline-flex shrink-0 rounded-full border border-base-content/20 overflow-hidden"
                    style={themeStyle(theme)}
                    aria-hidden="true"
                  >
                    <span className="w-3.5 h-5 bg-base-100" />
                    <span className="w-3.5 h-5 bg-primary" />
                    <span className="w-3.5 h-5 bg-secondary" />
                    <span className="w-3.5 h-5 bg-accent" />
                  </span>
                  <span id={`custom-theme-label-${theme.slug}`}>{theme.label}</span>
                </>
              }
              descriptor={<span className="font-mono">{`custom-${theme.slug}`}</span>}
              badges={
                <span className="badge badge-sm badge-outline gap-1">
                  <HeroIcon name={theme.scheme === "dark" ? "moon" : "sun"} className="w-3 h-3" />
                  {theme.scheme === "dark" ? t("Dark") : t("Light")}
                </span>
              }
              actions={
                <RowActions id={`custom-theme-actions-${theme.slug}`}>
                  <RowAction
                    id={`rename-theme-${theme.slug}`}
                    icon="pencil"
                    title={t("Rename")}
                    onClick={() => setRenameTheme(theme)}
                  />
                  <a
                    id={`export-theme-${theme.slug}`}
                    href={`/admin/themes/${theme.slug}/export.css`}
                    download
                    className="btn btn-sm btn-ghost join-item"
                    title={t("Export as CSS")}
                    aria-label={t("Export as CSS")}
                  >
                    <HeroIcon name="arrow-down-tray" className="w-4 h-4" />
                  </a>
                  <RowAction
                    id={`delete-theme-${theme.slug}`}
                    icon="trash"
                    title={t("Delete")}
                    destructive
                    disabled={remove.isPending}
                    onClick={() => {
                      if (window.confirm(t("Delete %{label}?", { label: theme.label }))) {
                        remove.mutate(theme);
                      }
                    }}
                  />
                </RowActions>
              }
            />
          ))}
        </AdminList>
      </AdminSection>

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
    </>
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
    <AdminModal
      id="import-theme-modal"
      icon="swatch"
      title={t("Import theme")}
      subtitle={t("A daisyUI theme, pasted or as a .css file")}
      onClose={onClose}
    >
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
          <button
            type="submit"
            className="btn btn-primary"
            disabled={create.isPending || css.trim() === ""}
          >
            {t("Import")}
          </button>
        </div>
      </form>
    </AdminModal>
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
