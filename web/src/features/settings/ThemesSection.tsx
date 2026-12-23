import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type CSSProperties, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { bootstrapQuery } from "../../app/auth";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { check, errorText } from "../accounts/adminUi";
import {
  AdminList,
  AdminModal,
  AdminModalActions,
  AdminRow,
  AdminSection,
  Field,
  HeroIcon,
  RowAction,
  RowActions,
} from "../accounts/kit";

type Theme = components["schemas"]["CustomThemeBody"];
type Previewed = components["schemas"]["PreviewedTheme"];
type Preview = components["schemas"]["ThemePreview"];

const MAX_THEME_BYTES = 64 * 1024;
const THEME_EXAMPLE: string = '@plugin "daisyui/theme" {\n  name: "mytheme";\n  ...\n}';
const GENERATOR_URL = "https://daisyui.com/theme-generator/";

/** The textarea's `phx-debounce`. */
const PREVIEW_DELAY_MS = 300;

/** Parses a theme on the server without storing it. */
const previewQuery = (css: string) => ({
  queryKey: ["admin", "theme-preview", css] as const,
  queryFn: async (): Promise<Preview> => {
    const { data, error } = await api.POST("/api/v1/accounts/themes/preview", { body: { css } });
    if (error || !data) {
      throw new Error("could not preview the theme", { cause: error });
    }
    return data;
  },
  staleTime: Number.POSITIVE_INFINITY,
  gcTime: 0,
});

/**
 * The theme's own colours, set inline so they work for a saved theme and an
 * unsaved preview alike (`custom_theme_declarations/2`).
 */
function themeStyle(theme: Pick<Theme, "scheme" | "variables">): CSSProperties {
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

function SchemeBadge({ scheme }: { scheme: string }) {
  const t = useT();
  return (
    <span className="badge badge-sm badge-outline gap-1">
      <HeroIcon name={scheme === "dark" ? "moon" : "sun"} className="w-3 h-3" />
      {scheme === "dark" ? t("Dark") : t("Light")}
    </span>
  );
}

export function ThemesSection({ onFlash }: { onFlash: (flash: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const [importOpen, setImportOpen] = useState(false);
  const [renaming, setRenaming] = useState<string | null>(null);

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

  const deletePrompt = (theme: Theme) =>
    theme.selections === 0
      ? t("Delete %{label}? Nobody has picked it.", { label: theme.label })
      : t.nt(
          "Delete %{label}? %{count} user has picked it and will go back to the default theme.",
          "Delete %{label}? %{count} users have picked it and will go back to the default theme.",
          theme.selections,
          { label: theme.label },
        );

  // The bootstrap carries every theme's CSS and the profile's picker list.
  const refresh = () =>
    Promise.all([
      queryClient.invalidateQueries({ queryKey: ["admin", "themes"] }),
      queryClient.invalidateQueries({ queryKey: bootstrapQuery.queryKey }),
    ]);
  const rows = themes.data ?? [];

  const remove = useMutation({
    mutationFn: async (theme: Theme) => {
      const { error, response } = await api.DELETE("/api/v1/accounts/themes/{id}", {
        params: { path: { id: theme.id } },
      });
      check(response.ok, error);
    },
    onSuccess: (_, theme) => {
      onFlash({ kind: "info", text: t("Deleted %{label}", { label: theme.label }) });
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
              descriptor={
                <>
                  <span className="font-mono">{`custom-${theme.slug}`}</span>
                  {theme.selections > 0 && (
                    <span>
                      {" "}
                      ·{" "}
                      {t.nt(
                        "picked by %{count} user",
                        "picked by %{count} users",
                        theme.selections,
                      )}
                    </span>
                  )}
                </>
              }
              badges={<SchemeBadge scheme={theme.scheme} />}
              actions={
                <RowActions id={`custom-theme-actions-${theme.slug}`}>
                  <RowAction
                    id={`rename-theme-${theme.slug}`}
                    icon="pencil"
                    title={t("Rename")}
                    onClick={() => setRenaming(renaming === theme.id ? null : theme.id)}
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
                      if (window.confirm(deletePrompt(theme))) {
                        remove.mutate(theme);
                      }
                    }}
                  />
                </RowActions>
              }
              body={
                renaming === theme.id && (
                  <RenameThemeForm
                    theme={theme}
                    onClose={() => setRenaming(null)}
                    onDone={(label) => {
                      setRenaming(null);
                      onFlash({ kind: "info", text: t("Renamed to %{label}", { label }) });
                      void refresh();
                    }}
                  />
                )
              }
            />
          ))}
        </AdminList>
      </AdminSection>

      {importOpen && (
        <ImportThemeModal
          onClose={() => setImportOpen(false)}
          onDone={(label) => {
            setImportOpen(false);
            onFlash({ kind: "info", text: t("Imported %{label}", { label }) });
            void refresh();
          }}
        />
      )}
    </>
  );
}

/** `import_modal/1`: paste or upload, then a live preview of the parsed theme. */
function ImportThemeModal({
  onClose,
  onDone,
}: {
  onClose: () => void;
  onDone: (label: string) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const [css, setCss] = useState("");
  // What the preview shows: the text once typing pauses, a chosen file at once.
  const [settled, setSettled] = useState("");
  const [problems, setProblems] = useState<string[]>([]);
  const [fileError, setFileError] = useState<string | null>(null);
  // The label of the stored theme this one would replace.
  const [taken, setTaken] = useState<string | null>(null);
  useEffect(() => {
    const timer = setTimeout(() => setSettled(css), PREVIEW_DELAY_MS);
    return () => clearTimeout(timer);
  }, [css]);

  const parsed = useQuery({
    ...previewQuery(settled),
    enabled: settled.trim() !== "",
    // Keeps the last theme on screen while the next one is parsed.
    placeholderData: (previous) => previous,
  });
  const preview = css.trim() === "" || settled.trim() === "" ? undefined : parsed.data;
  const errors = problems.length > 0 ? problems : (preview?.errors ?? []);

  const create = useMutation({
    mutationFn: async (replace: boolean) => {
      const { theme, errors } = await queryClient.fetchQuery(previewQuery(css));
      if (!theme) {
        return { errors };
      }
      const { data, error, response } = await api.POST("/api/v1/accounts/themes", {
        body: { css, replace },
      });
      if (response.status === 409) {
        return { taken: theme.label };
      }
      check(response.ok, error);
      return { imported: data?.label ?? theme.label };
    },
    onSuccess: (outcome) => {
      if (outcome.imported !== undefined) {
        onDone(outcome.imported);
      } else if (outcome.taken !== undefined) {
        setTaken(outcome.taken);
      } else {
        setProblems(outcome.errors);
      }
    },
    onError: (err: Error) => setProblems([errorText(err, t("An error occurred"))]),
  });
  const edit = (next: string) => {
    setCss(next);
    setProblems([]);
    setTaken(null);
  };
  const upload = async (file: File | undefined) => {
    setFileError(null);
    if (!file) {
      return;
    }
    if (!file.name.toLowerCase().endsWith(".css")) {
      setFileError(`${file.name}: ${t("Only .css files can be imported.")}`);
      return;
    }
    if (file.size > MAX_THEME_BYTES) {
      setFileError(`${file.name}: ${t("The file is larger than 64 KB.")}`);
      return;
    }
    try {
      const text = new TextDecoder("utf-8", { fatal: true }).decode(await file.arrayBuffer());
      edit(text);
      setSettled(text);
    } catch {
      setProblems([t("The file is not UTF-8 text.")]);
    }
  };
  return (
    <AdminModal
      id="import-theme-modal"
      icon="swatch"
      title={t("Import theme")}
      subtitle={t("A daisyUI theme, pasted or as a .css file")}
      onClose={onClose}
    >
      <form
        id="import-theme-form"
        onSubmit={(e) => {
          e.preventDefault();
          setTaken(null);
          if (css.trim() === "") {
            setProblems([t("Paste a theme's CSS or choose a .css file.")]);
            return;
          }
          setProblems([]);
          create.mutate(false);
        }}
        className="space-y-4"
      >
        <label className="block">
          <span className="mb-1 block text-sm">{t("Theme CSS")}</span>
          <textarea
            rows={9}
            spellCheck={false}
            autoComplete="off"
            placeholder={THEME_EXAMPLE}
            className="textarea w-full bg-base-200/50 font-mono text-xs leading-relaxed focus:bg-base-100"
            value={css}
            onChange={(e) => edit(e.target.value)}
          />
        </label>
        <div className="space-y-1">
          <label htmlFor="import-theme-file" className="text-sm font-medium text-base-content/80">
            {t("Or upload a .css file")}
          </label>
          <input
            id="import-theme-file"
            type="file"
            accept=".css"
            className="file-input file-input-bordered file-input-sm w-full"
            onChange={(e) => void upload(e.target.files?.[0])}
          />
          <p className="text-xs text-base-content/60">
            {t("An uploaded file is used instead of the pasted text. 64 KB at most.")}
          </p>
          {fileError && (
            <p role="alert" className="text-xs text-error">
              {fileError}
            </p>
          )}
        </div>
        {errors.length > 0 && (
          <div id="import-theme-errors" role="alert" className="alert alert-error items-start">
            <HeroIcon name="exclamation-circle" className="w-5 h-5 shrink-0" />
            <div className="text-sm">
              <p className="font-semibold">{t("This theme cannot be imported")}</p>
              <ul className="list-disc ms-4 mt-1 space-y-0.5">
                {errors.map((error) => (
                  <li key={error}>{serverText(error)}</li>
                ))}
              </ul>
            </div>
          </div>
        )}
        {taken !== null && (
          <div id="import-theme-collision" role="alert" className="alert alert-warning">
            <HeroIcon name="exclamation-triangle" className="w-5 h-5 shrink-0" />
            <span className="text-sm">
              {t("A theme called %{label} already exists. Replace it with this one?", {
                label: taken,
              })}
            </span>
            <button
              id="replace-theme-button"
              type="button"
              className="btn btn-sm btn-warning"
              disabled={create.isPending}
              onClick={() => create.mutate(true)}
            >
              {t("Replace")}
            </button>
          </div>
        )}
        {preview?.theme && problems.length === 0 && <ThemePreviewCard theme={preview.theme} />}
        <AdminModalActions>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            id="import-theme-save"
            type="submit"
            className="btn btn-primary"
            disabled={create.isPending}
          >
            {t("Import")}
          </button>
        </AdminModalActions>
      </form>
    </AdminModal>
  );
}

/** The unsaved theme drawn in its own colours (`preview/1`). */
function ThemePreviewCard({ theme }: { theme: Previewed }) {
  const t = useT();
  return (
    <div className="space-y-2">
      <div className="flex items-center justify-between gap-2">
        <span className="text-sm font-medium text-base-content/80">{t("Preview")}</span>
        <SchemeBadge scheme={theme.scheme} />
      </div>
      <div
        id="import-theme-preview"
        data-theme={`custom-${theme.slug}`}
        style={themeStyle(theme)}
        className="rounded-box border border-base-300 bg-base-100 text-base-content p-4 space-y-3"
      >
        <div className="flex items-center justify-between gap-2">
          <h4 className="font-semibold [overflow-wrap:anywhere]">{theme.label}</h4>
          <span className="badge badge-primary badge-sm">{t("New")}</span>
        </div>
        <p className="text-sm text-base-content/70">
          {t("Body text sits on the base colour. Buttons, badges and links use the accents.")}
        </p>
        <div className="flex flex-wrap gap-2">
          <span className="btn btn-sm btn-primary pointer-events-none">{t("Primary")}</span>
          <span className="btn btn-sm btn-secondary pointer-events-none">{t("Secondary")}</span>
          <span className="btn btn-sm btn-accent pointer-events-none">{t("Accent")}</span>
        </div>
        <div className="flex flex-wrap gap-2 rounded-field bg-base-200 p-2">
          <span className="badge badge-outline badge-sm font-mono">{`custom-${theme.slug}`}</span>
          <span className="badge badge-ghost badge-sm">{theme.base}</span>
        </div>
      </div>
      {theme.ignored.length > 0 && (
        <div id="import-theme-ignored" className="alert alert-info items-start text-sm">
          <HeroIcon name="information-circle" className="w-5 h-5 shrink-0" />
          <span>
            {t("Only daisyUI theme variables are imported. These were ignored: %{names}", {
              names: theme.ignored.join(", "),
            })}
          </span>
        </div>
      )}
    </div>
  );
}

/** The row's inline rename form. */
function RenameThemeForm({
  theme,
  onClose,
  onDone,
}: {
  theme: Theme;
  onClose: () => void;
  onDone: (label: string) => void;
}) {
  const t = useT();
  const [label, setLabel] = useState(theme.label);
  const [error, setError] = useState<string | null>(null);
  const rename = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.PATCH("/api/v1/accounts/themes/{id}", {
        params: { path: { id: theme.id } },
        body: { label: label.trim() },
      });
      check(response.ok, error);
      return data?.label ?? label.trim();
    },
    onSuccess: onDone,
    onError: (err: Error) => setError(errorText(err, t("An error occurred"))),
  });
  return (
    <form
      id={`rename-theme-form-${theme.slug}`}
      onSubmit={(e) => {
        e.preventDefault();
        setError(null);
        rename.mutate();
      }}
    >
      <div className="flex flex-wrap items-end gap-2">
        <Field
          id={`rename-theme-input-${theme.slug}`}
          label={t("Name")}
          maxLength={60}
          required
          autoComplete="off"
          autoFocus
          containerClass="flex-1 min-w-48"
          className="input input-sm w-full"
          value={label}
          error={error}
          onChange={(e) => setLabel(e.target.value)}
        />
        <button type="submit" className="btn btn-sm btn-primary" disabled={rename.isPending}>
          {t("Save")}
        </button>
        <button type="button" className="btn btn-sm btn-ghost" onClick={onClose}>
          {t("Cancel")}
        </button>
      </div>
    </form>
  );
}
