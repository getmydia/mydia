import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { registerEventInvalidations } from "../../app/events";
import { useTimePrefs } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { check, type Flash, FlashBanner, formatDateTime, Modal } from "../accounts/adminUi";
import {
  AdminList,
  AdminPage,
  AdminRow,
  EnvLockBadge,
  HeroIcon,
  RowAction,
  RowActions,
} from "../accounts/kit";

type Translate = ReturnType<typeof useT>;
type LibraryPath = components["schemas"]["LibraryPath"];
type Input = components["schemas"]["LibraryPathInput"];

export const libraryPathsKey = ["admin", "library-paths"] as const;
registerEventInvalidations("settings.library_paths_changed", [[...libraryPathsKey]]);

export const libraryPathsQuery = {
  queryKey: libraryPathsKey,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/settings/library-paths");
    if (error || !data) {
      throw new Error("could not load library paths", { cause: error });
    }
    return data;
  },
};

const FIELDS = [
  "name",
  "path",
  "type",
  "scan_interval",
  "tv_metadata_source",
  "category_paths",
] as const;
type Field = (typeof FIELDS)[number];

const CATEGORIES: Record<string, string[]> = {
  movies: ["movie", "anime_movie", "cartoon_movie"],
  series: ["tv_show", "anime_series", "cartoon_series"],
  mixed: ["movie", "anime_movie", "cartoon_movie", "tv_show", "anime_series", "cartoon_series"],
};

function categoryLabel(t: Translate, key: string): string {
  switch (key) {
    case "movie":
      return t("Movie");
    case "anime_movie":
      return t.pt("media category", "Anime Movie");
    case "cartoon_movie":
      return t.pt("media category", "Cartoon Movie");
    case "tv_show":
      return t("TV Show");
    case "anime_series":
      return t.pt("media category", "Anime Series");
    case "cartoon_series":
      return t.pt("media category", "Cartoon Series");
    default:
      return key;
  }
}

/** A server message's remainder (after its `<field> ` prefix) as Elixir words it. */
function fieldMessage(t: Translate, message: string): string {
  switch (message) {
    case "directory does not exist":
      return t("directory does not exist");
    case "path is not a directory":
      return t("path is not a directory");
    case "directory is not accessible (permission denied)":
      return t("directory is not accessible (permission denied)");
    case "can't be blank":
      return t("can't be blank");
    default: {
      const read = /^cannot read directory: (.*)$/.exec(message);
      return read ? t("cannot read directory: %{reason}", { reason: read[1] }) : message;
    }
  }
}

function sentence(t: Translate, message: string): string {
  switch (message) {
    case "Library type cannot serve as default for that kind":
      return t("Library type cannot serve as default for that kind");
    case "Cannot edit environment-configured libraries":
      return t("Cannot edit environment-configured libraries");
    case "Cannot delete environment-configured libraries":
      return t("Cannot delete environment-configured libraries");
    default:
      return message;
  }
}

type Failure = { fields: Partial<Record<Field, string>>; general: string | null };

/** Splits a changeset error (`<field> <message>`) from a whole-sentence one. */
function classify(t: Translate, e: unknown): Failure {
  const message = e instanceof Error ? e.message : "";
  if (!message) {
    return { fields: {}, general: t("An error occurred") };
  }
  for (const field of FIELDS) {
    if (message.startsWith(`${field} `)) {
      return {
        fields: { [field]: fieldMessage(t, message.slice(field.length + 1)) },
        general: null,
      };
    }
  }
  return { fields: {}, general: sentence(t, message) };
}

const idParam = (id: string) => ({ params: { path: { id } } });

export function LibraryPathsPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const paths = useQuery(libraryPathsQuery);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [editing, setEditing] = useState<LibraryPath | "new" | null>(null);
  const [deleting, setDeleting] = useState<LibraryPath | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Library Paths")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: libraryPathsKey });

  const remove = useMutation({
    mutationFn: async (lp: LibraryPath) => {
      const { error, response } = await api.DELETE(
        "/api/v1/settings/library-paths/{id}",
        idParam(lp.id),
      );
      check(response.ok, error);
    },
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Library path deleted successfully") });
      setDeleting(null);
      void refresh();
    },
    onError: (e) => {
      setFlash({ kind: "error", text: classify(t, e).general ?? t("An error occurred") });
      setDeleting(null);
      void refresh();
    },
  });

  const maintain = useMutation({
    mutationFn: async ({
      lp,
      action,
    }: {
      lp: LibraryPath;
      action: "reclassify" | "reorganize" | "rename" | "sidecars";
    }) => {
      const params = idParam(lp.id);
      const result =
        action === "reclassify"
          ? await api.POST("/api/v1/library/paths/{id}/reclassify", params)
          : action === "reorganize"
            ? await api.POST("/api/v1/library/paths/{id}/reorganize", params)
            : action === "rename"
              ? await api.POST("/api/v1/library/paths/{id}/rename", params)
              : await api.POST("/api/v1/library/paths/{id}/sidecar-cleanup", params);
      check(result.response.ok, result.error);
    },
    onSuccess: (_, { action }) =>
      setFlash({
        kind: "info",
        text:
          action === "reclassify"
            ? t("Media reclassification started...")
            : action === "reorganize"
              ? t("Library reorganization started...")
              : action === "rename"
                ? t("Library rename started...")
                : t("Sidecar cleanup started..."),
      }),
    onError: (_, { action }) =>
      setFlash({
        kind: "error",
        text:
          action === "reclassify"
            ? t("Failed to start reclassification")
            : action === "rename"
              ? t("Failed to start rename")
              : action === "sidecars"
                ? t("Failed to start cleanup")
                : t("An error occurred"),
      }),
  });

  return (
    <AdminPage
      page="library_paths"
      count={paths.data?.length}
      actions={
        <div className="flex items-center gap-2">
          <div className="dropdown md:dropdown-end">
            {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
            <div
              tabIndex={0}
              role="button"
              id="library-export-menu"
              className="btn btn-sm btn-ghost"
            >
              <HeroIcon name="arrow-down-tray" className="w-4 h-4" /> {t("Export")}
            </div>
            <ul
              // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors Elixir markup (UI parity)
              tabIndex={0}
              className="dropdown-content menu bg-base-200 rounded-box z-10 w-40 p-2 shadow"
            >
              <li>
                <a id="library-export-json" href="/api/v1/library/export?format=json" download>
                  JSON
                </a>
              </li>
              <li>
                <a id="library-export-csv" href="/api/v1/library/export?format=csv" download>
                  CSV
                </a>
              </li>
              <li>
                <a
                  id="library-export-files-csv"
                  href="/api/v1/library/export?format=files_csv"
                  download
                >
                  {t("Files (CSV)")}
                </a>
              </li>
            </ul>
          </div>
          <button
            id="new-library-path"
            type="button"
            className="btn btn-sm btn-primary"
            onClick={() => setEditing("new")}
          >
            <HeroIcon name="plus" className="w-4 h-4" /> {t("New")}
          </button>
        </div>
      }
    >
      <FlashBanner flash={flash} />
      {paths.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {paths.data && (
        <AdminList
          id="library-paths"
          isEmpty={paths.data.length === 0}
          empty={t("No library paths configured yet. Add a media directory to get started.")}
        >
          {paths.data.map((lp) => (
            <LibraryPathRow
              key={lp.id}
              lp={lp}
              onEdit={() => setEditing(lp)}
              onDelete={() => setDeleting(lp)}
              onMaintain={(action) => maintain.mutate({ lp, action })}
            />
          ))}
        </AdminList>
      )}

      {editing && (
        <LibraryPathModal
          existing={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            setFlash({ kind: "info", text: t("Library path saved successfully") });
            void refresh();
          }}
        />
      )}
      {deleting && (
        <Modal
          id="library-path-delete"
          title={t("Delete library %{name}?", { name: deleting.display_name })}
          onClose={() => setDeleting(null)}
        >
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setDeleting(null)}>
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={remove.isPending}
              onClick={() => remove.mutate(deleting)}
            >
              {t("Delete")}
            </button>
          </div>
        </Modal>
      )}
    </AdminPage>
  );
}

const TYPE_ICON: Record<string, string> = {
  series: "tv",
  movies: "film",
  mixed: "square-3-stack-3d",
};
const TYPE_BADGE: Record<string, string> = {
  series: "badge-info",
  movies: "badge-accent",
  mixed: "badge-secondary",
};

function LibraryPathRow({
  lp,
  onEdit,
  onDelete,
  onMaintain,
}: {
  lp: LibraryPath;
  onEdit: () => void;
  onDelete: () => void;
  onMaintain: (action: "reclassify" | "reorganize" | "rename" | "sidecars") => void;
}) {
  const t = useT();
  const prefs = useTimePrefs();
  const lastScan = formatDateTime(lp.last_scan_at, prefs);
  const runtime = lp.read_only;
  return (
    <AdminRow
      id={`library-path-${lp.id}`}
      title={
        <>
          <span id={`library-path-${lp.id}-name`}>{lp.display_name}</span>
          {runtime && <EnvLockBadge />}
        </>
      }
      descriptor={<span className="font-mono">{lp.path}</span>}
      details={
        lastScan ? (
          <p className="text-xs text-base-content/50">
            {t("Last scan: %{time}", { time: lastScan })}
          </p>
        ) : undefined
      }
      badges={
        <>
          <MetadataBadge lp={lp} />
          <span className={`badge badge-sm ${TYPE_BADGE[lp.type] ?? "badge-ghost"}`}>
            <HeroIcon name={TYPE_ICON[lp.type] ?? "folder"} className="w-3 h-3 mr-1" />
            {typeLabel(t, lp.type)}
          </span>
          {(lp.default_for_movies || lp.default_for_series) && (
            <span className="badge badge-sm badge-outline">{t("Default")}</span>
          )}
          <span className={`badge badge-sm ${lp.monitored ? "badge-success" : "badge-ghost"}`}>
            {lp.monitored ? t.pt("monitoring", "Monitored") : t.pt("monitoring", "Not Monitored")}
          </span>
        </>
      }
      actions={
        <div className="flex items-center gap-2 ml-auto sm:ml-2">
          <MaintenanceMenu lp={lp} onMaintain={onMaintain} />
          <RowActions>
            <RowAction
              id={`edit-library-path-${lp.id}`}
              icon="pencil"
              title={t("Edit")}
              disabled={runtime}
              disabledReason={
                runtime ? t("Cannot edit environment-configured libraries") : undefined
              }
              onClick={onEdit}
            />
            <RowAction
              id={`delete-library-path-${lp.id}`}
              icon="trash"
              title={t("Delete")}
              destructive
              disabled={runtime}
              disabledReason={
                runtime ? t("Cannot delete environment-configured libraries") : undefined
              }
              onClick={onDelete}
            />
          </RowActions>
        </div>
      }
    />
  );
}

// SIMPLIFIED(settings): Elixir previews a reorganize or rename in a modal before it runs and shows a
// spinner while the job runs (`MaintenanceModals`, PubSub progress). The API only enqueues, so each
// action here enqueues straight away and the row shows no progress. A full port needs preview
// endpoints for reorganize, bulk rename and sidecar cleanup plus job progress events.
function MaintenanceMenu({
  lp,
  onMaintain,
}: {
  lp: LibraryPath;
  onMaintain: (action: "reclassify" | "reorganize" | "rename" | "sidecars") => void;
}) {
  const t = useT();
  const run = (action: "reclassify" | "reorganize" | "rename" | "sidecars") => () => {
    (document.activeElement as HTMLElement | null)?.blur();
    onMaintain(action);
  };
  return (
    <div className="dropdown dropdown-end">
      {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
      <div tabIndex={0} role="button" className="btn btn-sm btn-ghost gap-1">
        <HeroIcon name="cog-6-tooth" className="w-4 h-4" />
        <span className="hidden sm:inline">{t("Actions")}</span>
        <HeroIcon name="chevron-down" className="w-3 h-3" />
      </div>
      <ul
        // biome-ignore lint/a11y/noNoninteractiveTabindex: mirrors Elixir markup (UI parity)
        tabIndex={0}
        className="dropdown-content z-[1] menu p-2 shadow-lg bg-base-100 rounded-box w-56"
      >
        <li>
          <button type="button" onClick={run("reclassify")}>
            <HeroIcon name="tag" className="w-4 h-4" /> {t("Re-classify All")}
          </button>
        </li>
        {lp.auto_organize ? (
          <>
            <li className="menu-title pt-2">
              <span>{t("File Organization")}</span>
            </li>
            <li>
              <button type="button" onClick={run("reorganize")}>
                <HeroIcon name="folder-arrow-down" className="w-4 h-4" /> {t("Reorganize Files")}
              </button>
            </li>
          </>
        ) : (
          <>
            <li className="menu-title pt-2">
              <span className="text-base-content/50">{t("File Organization")}</span>
            </li>
            <li className="disabled">
              <span className="text-base-content/40 text-xs">
                {t("Enable auto-organize to move files")}
              </span>
            </li>
          </>
        )}
        <li className="menu-title pt-2">
          <span>{t("Maintenance")}</span>
        </li>
        <li>
          <button type="button" id={`rename-files-${lp.id}`} onClick={run("rename")}>
            <HeroIcon name="pencil-square" className="w-4 h-4" /> {t("Rename files")}
          </button>
        </li>
        {!lp.path.startsWith("s3://") && (
          <li>
            <button type="button" id={`cleanup-sidecars-${lp.id}`} onClick={run("sidecars")}>
              <HeroIcon name="trash" className="w-4 h-4" /> {t("Clean up orphaned sidecars")}
            </button>
          </li>
        )}
      </ul>
    </div>
  );
}

function typeLabel(t: Translate, type: string) {
  return type === "movies"
    ? t("Movies")
    : type === "series"
      ? t("Series")
      : type === "mixed"
        ? t("Mixed")
        : type;
}

function MetadataBadge({ lp }: { lp: LibraryPath }) {
  const t = useT();
  const source = lp.type === "movies" ? "TMDB" : lp.tv_metadata_source === "tmdb" ? "TMDB" : "TVDB";
  return (
    <span
      className={`badge badge-sm tooltip ${source === "TMDB" ? "badge-primary" : "badge-neutral"}`}
      data-tip={t("Metadata source")}
    >
      <HeroIcon name="circle-stack" className="w-3 h-3 mr-1" />
      {source}
    </span>
  );
}

const SCAN_PRESETS = [900, 3600, 21600, 43200, 86400];

function LibraryPathModal({
  existing,
  onClose,
  onSaved,
}: {
  existing: LibraryPath | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const [name, setName] = useState(existing?.name ?? "");
  const [path, setPath] = useState(existing?.path ?? "");
  const [type, setType] = useState(existing?.type ?? "movies");
  const [scan, setScan] = useState(
    existing?.scan_interval == null ? "" : String(existing.scan_interval),
  );
  const [source, setSource] = useState(existing?.tv_metadata_source ?? "tvdb");
  const [monitored, setMonitored] = useState(existing?.monitored ?? true);
  const [autoImport, setAutoImport] = useState(existing?.auto_import ?? false);
  const [autoOrganize, setAutoOrganize] = useState(existing?.auto_organize ?? false);
  const [autoRename, setAutoRename] = useState(existing?.auto_rename ?? true);
  const [writeNfo, setWriteNfo] = useState(existing?.write_nfo ?? false);
  const [defMovies, setDefMovies] = useState(existing?.default_for_movies ?? false);
  const [defSeries, setDefSeries] = useState(existing?.default_for_series ?? false);
  const [categoryPaths, setCategoryPaths] = useState<Record<string, string>>(
    existing?.category_paths ?? {},
  );
  const [failure, setFailure] = useState<Failure | null>(null);

  const categories = CATEGORIES[type] ?? [];
  const isSeries = type === "series" || type === "mixed";
  const isMovies = type === "movies" || type === "mixed";

  const save = useMutation({
    mutationFn: async () => {
      const body: Input = {
        name: name.trim() === "" ? null : name.trim(),
        path: path.trim(),
        type,
        scan_interval: scan === "" ? null : Number(scan),
        monitored,
        auto_import: autoImport,
        auto_organize: autoOrganize,
        auto_rename: autoRename,
        write_nfo: writeNfo,
        default_for_movies: isMovies && defMovies,
        default_for_series: isSeries && defSeries,
        category_paths: Object.fromEntries(
          Object.entries(categoryPaths).filter(
            ([k, v]) => categories.includes(k) && v.trim() !== "",
          ),
        ),
      };
      if (isSeries) {
        body.tv_metadata_source = source;
      }
      const { error, response } = existing
        ? await api.PATCH("/api/v1/settings/library-paths/{id}", { ...idParam(existing.id), body })
        : await api.POST("/api/v1/settings/library-paths", { body });
      check(response.ok, error);
    },
    onSuccess: onSaved,
    onError: (e) => setFailure(classify(t, e)),
  });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    setFailure(null);
    save.mutate();
  };

  const scanOptions: [string, string][] = [
    ["", t("Off (manual only)")],
    ["900", t("Every 15 minutes")],
    ["3600", t("Every hour")],
    ["21600", t("Every 6 hours")],
    ["43200", t("Every 12 hours")],
    ["86400", t("Daily")],
  ];
  if (scan !== "" && !SCAN_PRESETS.includes(Number(scan))) {
    scanOptions.push([scan, `${scan}s`]);
  }

  const fieldError = (f: Field) =>
    failure?.fields[f] && (
      <p role="alert" className="mt-1 text-sm text-error">
        {failure.fields[f]}
      </p>
    );
  const hasFieldErrors = failure !== null && Object.keys(failure.fields).length > 0;
  const toggle = (
    icon: string,
    color: string,
    label: string,
    hint: string,
    value: boolean,
    set: (v: boolean) => void,
  ) => (
    <label className="flex cursor-pointer items-center justify-between gap-3 rounded-lg bg-base-200 px-4 py-3">
      <span className="flex items-center gap-3">
        <HeroIcon name={icon} className="w-4 h-4 shrink-0 text-base-content/60" />
        <span>
          <span className="block text-sm font-medium">{label}</span>
          <span className="block text-xs text-base-content/50">{hint}</span>
        </span>
      </span>
      <input
        type="checkbox"
        className={`toggle ${color} toggle-sm`}
        checked={value}
        onChange={(e) => set(e.target.checked)}
      />
    </label>
  );

  return (
    <Modal
      id="library-path-modal"
      icon={existing ? "hero-pencil-square" : "hero-folder-plus"}
      title={existing ? t("Edit Library") : t("Add Library")}
      subtitle={existing ? t("Update library settings") : t("Configure a new media directory")}
      headerAside={
        <label className="label cursor-pointer gap-2">
          <span className="label-text text-sm">{t.pt("monitoring", "Monitored")}</span>
          <input
            type="checkbox"
            className="toggle toggle-success toggle-sm"
            checked={monitored}
            onChange={(e) => setMonitored(e.target.checked)}
          />
        </label>
      }
      onClose={onClose}
    >
      {(hasFieldErrors || failure?.general) && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{failure?.general ?? t("Please fix the validation errors")}</span>
        </div>
      )}
      <form onSubmit={submit} noValidate className="space-y-4">
        <div>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Name")}</span>
            <input
              className="input input-bordered w-full"
              value={name}
              maxLength={60}
              placeholder={
                path
                  ? path.replace(/\/+$/, "").split("/").pop() || path
                  : t("Defaults to the folder name")
              }
              onChange={(e) => setName(e.target.value)}
            />
          </label>
          {fieldError("name")}
        </div>
        <div className="grid grid-cols-6 gap-3">
          <div className="col-span-6 md:col-span-4">
            <label className="form-control w-full">
              <span className="label-text mb-1 block">{t("Path")}</span>
              <input
                className="input input-bordered w-full font-mono"
                value={path}
                placeholder="/path/to/media"
                onChange={(e) => setPath(e.target.value)}
              />
            </label>
            <p className="mt-1 text-xs text-base-content/50">
              {t("A folder on this server, or s3://<storage backend>/<prefix>.")}
            </p>
            {fieldError("path")}
          </div>
          <div className="col-span-6 md:col-span-2">
            <label className="form-control w-full">
              <span className="label-text mb-1 block">{t.pt("library type", "Type")}</span>
              <select
                className="select select-bordered w-full"
                value={type}
                onChange={(e) => setType(e.target.value)}
              >
                <option value="movies">{t("Movies")}</option>
                <option value="series">{t("TV Shows")}</option>
                <option value="mixed">{t("Mixed")}</option>
              </select>
            </label>
            {fieldError("type")}
          </div>
        </div>
        <div>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Automatic scanning")}</span>
            <select
              className="select select-bordered w-full"
              value={scan}
              onChange={(e) => setScan(e.target.value)}
            >
              {scanOptions.map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </select>
          </label>
          <p className="mt-1 text-sm text-base-content/60">
            {t("How often Mydia rescans this folder for files added outside of downloads.")}{" "}
            {t("Manual re-scans always work regardless of this setting.")}
          </p>
          {fieldError("scan_interval")}
        </div>
        {isSeries && (
          <div>
            <label className="form-control w-full">
              <span className="label-text mb-1 block">{t("TV Metadata Source")}</span>
              <select
                className="select select-bordered w-full"
                value={source}
                onChange={(e) => setSource(e.target.value)}
              >
                <option value="tvdb">TheTVDB</option>
                <option value="tmdb">TMDB</option>
              </select>
            </label>
            <p className="mt-1 text-xs text-base-content/50">
              {t("Provider for TV show metadata. Existing shows keep their data until refreshed.")}
            </p>
            {fieldError("tv_metadata_source")}
          </div>
        )}
        <div className="divider my-1" />
        <div className="flex items-center gap-2 text-sm font-medium text-base-content/80">
          <HeroIcon name="cog-6-tooth" className="w-4 h-4" />
          {t("Options")}
        </div>
        <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
          {toggle(
            "arrow-down-tray",
            "toggle-primary",
            t("Auto Import"),
            t("Let background scans import confident matches"),
            autoImport,
            setAutoImport,
          )}
          {toggle(
            "folder-open",
            "toggle-secondary",
            t("Auto Organize"),
            t("Sort into category folders"),
            autoOrganize,
            setAutoOrganize,
          )}
          {isMovies && (
            <label className="flex items-center gap-2">
              <input
                type="checkbox"
                className="checkbox checkbox-sm"
                checked={defMovies}
                onChange={(e) => setDefMovies(e.target.checked)}
              />
              <span className="text-sm">{t("Default library for movies")}</span>
            </label>
          )}
          {isSeries && (
            <label className="flex items-center gap-2">
              <input
                type="checkbox"
                className="checkbox checkbox-sm"
                checked={defSeries}
                onChange={(e) => setDefSeries(e.target.checked)}
              />
              <span className="text-sm">{t("Default library for series")}</span>
            </label>
          )}
          {toggle(
            "document-text",
            "toggle-accent",
            t("Write NFO Files"),
            t("Jellyfin/Kodi metadata files"),
            writeNfo,
            setWriteNfo,
          )}
          {toggle(
            "pencil-square",
            "toggle-warning",
            t("Auto Rename"),
            t("Rename files on import"),
            autoRename,
            setAutoRename,
          )}
        </div>
        {autoOrganize && categories.length > 0 && (
          <div className="space-y-3">
            <div className="flex items-center gap-2 text-sm font-medium text-base-content/80">
              <HeroIcon name="folder-open" className="w-4 h-4" />
              {t("Category Paths")}
            </div>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              {categories.map((key) => (
                <label key={key} className="form-control">
                  <span className="label-text mb-1 text-xs">{categoryLabel(t, key)}</span>
                  <input
                    className="input input-bordered input-sm"
                    value={categoryPaths[key] ?? ""}
                    placeholder={t("subfolder path")}
                    onChange={(e) => setCategoryPaths({ ...categoryPaths, [key]: e.target.value })}
                  />
                </label>
              ))}
            </div>
            {fieldError("category_paths")}
            <div className="divider text-xs opacity-60">{t("Path Preview")}</div>
            <div className="space-y-1 rounded-lg bg-base-300 p-3 font-mono text-xs">
              <div className="mb-2 text-base-content/60">
                {t("Base: %{path}", { path: path.trim() || t("(not set)") })}
              </div>
              {categories.map((key) => {
                const sub = (categoryPaths[key] ?? "").trim();
                const base = path.trim().replace(/\/+$/, "");
                return (
                  <div key={key} className="flex items-center gap-2">
                    <span
                      className={`h-1.5 w-1.5 shrink-0 rounded-full ${sub ? "bg-secondary" : "bg-base-content/30"}`}
                    />
                    <span className="text-base-content/70">{categoryLabel(t, key)}</span>
                    <span className="text-base-content/40">→</span>
                    <span className={sub ? "text-secondary" : "text-base-content/50"}>
                      {sub ? `${base}/${sub.replace(/^\/+/, "")}` : path.trim() || t("(base)")}
                    </span>
                  </div>
                );
              })}
            </div>
          </div>
        )}
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={save.isPending}>
            <HeroIcon name="check" className="w-4 h-4" />
            {existing ? t("Save Changes") : t("Add Library")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
