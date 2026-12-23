import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useId, useMemo, useState } from "react";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { errorText, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import { RowAction } from "./adminChrome";
import {
  type CardigannEngineStatus,
  configureDefinition,
  definitionSettingsQuery,
  type IndexerCardigannDefinition,
  type IndexerCardigannTestResult,
  type IndexerDefinitionSetting,
  testDefinition,
} from "./api";
import {
  healthStatusBadgeClass,
  healthStatusLabel,
  libraryTypeBadgeClass,
  libraryTypeLabel,
  needsLibraryConfig,
  shownEngine,
} from "./presentation";
import { VerifiedBadge } from "./VerifiedBadge";

export function LibraryBrowserModal({
  definitions,
  engine,
  loading,
  error,
  syncing,
  onSync,
  onToggle,
  onConfigure,
  onClose,
}: {
  definitions: IndexerCardigannDefinition[] | undefined;
  engine: CardigannEngineStatus | undefined;
  loading: boolean;
  error: unknown;
  syncing: boolean;
  onSync: () => void;
  onToggle: (definition: IndexerCardigannDefinition) => void;
  onConfigure: (definition: IndexerCardigannDefinition) => void;
  onClose: () => void;
}) {
  const t = useT();
  const [filterType, setFilterType] = useState("all");
  const [filterLanguage, setFilterLanguage] = useState("all");
  const [filterAdded, setFilterAdded] = useState("all");
  const [search, setSearch] = useState("");

  const all = definitions ?? [];
  const languages = useMemo(
    () => [...new Set(all.map((d) => d.language).filter((l): l is string => Boolean(l)))].sort(),
    [all],
  );
  const filtered = useMemo(() => {
    const needle = search.trim().toLowerCase();
    return all.filter((d) => {
      if (filterType !== "all" && d.type !== filterType) {
        return false;
      }
      if (filterLanguage !== "all" && d.language !== filterLanguage) {
        return false;
      }
      if (filterAdded === "added" && !d.in_library) {
        return false;
      }
      if (filterAdded === "not_added" && d.in_library) {
        return false;
      }
      if (needle) {
        const haystack = `${d.name} ${d.description ?? ""}`.toLowerCase();
        if (!haystack.includes(needle)) {
          return false;
        }
      }
      return true;
    });
  }, [all, filterType, filterLanguage, filterAdded, search]);

  const hasFilters =
    search !== "" || filterType !== "all" || filterLanguage !== "all" || filterAdded !== "all";

  return (
    <Modal
      id="indexer-library-modal"
      icon="hero-book-open"
      size="lg"
      title={t("Indexer Library")}
      subtitle={t("Browse and add indexers from the definition library")}
      onClose={onClose}
    >
      <div role="note" className="alert alert-warning mb-4">
        <Icon name="exclamation-triangle" className="h-5 w-5" />
        <span className="text-sm">
          <span className="font-medium">{t("Experimental:")}</span>{" "}
          {t(
            "Only a limited number of indexers have been tested. Prowlarr and Jackett integrations are stable and recommended.",
          )}
        </span>
      </div>
      <div className="mb-4 flex flex-wrap items-end gap-4 rounded-box bg-base-200 p-3">
        <label className="form-control min-w-48 flex-1">
          <span className="label-text mb-1 block text-xs">{t.pt("search", "Search")}</span>
          <input
            type="text"
            className="input input-bordered input-sm w-full"
            value={search}
            placeholder={t("Search by name or description...")}
            onChange={(e) => setSearch(e.target.value)}
          />
        </label>
        <label className="form-control">
          <span className="label-text mb-1 block text-xs">{t.pt("indexer type", "Type")}</span>
          <select
            className="select select-bordered select-sm"
            value={filterType}
            onChange={(e) => setFilterType(e.target.value)}
          >
            <option value="all">{t("All Types")}</option>
            <option value="public">{libraryTypeLabel(t, "public")}</option>
            <option value="private">{libraryTypeLabel(t, "private")}</option>
            <option value="semi-private">{libraryTypeLabel(t, "semi-private")}</option>
          </select>
        </label>
        <label className="form-control">
          <span className="label-text mb-1 block text-xs">{t("Language")}</span>
          <select
            className="select select-bordered select-sm"
            value={filterLanguage}
            onChange={(e) => setFilterLanguage(e.target.value)}
          >
            <option value="all">{t("All Languages")}</option>
            {languages.map((language) => (
              <option key={language} value={language}>
                {language}
              </option>
            ))}
          </select>
        </label>
        <label className="form-control">
          <span className="label-text mb-1 block text-xs">{t("Status")}</span>
          <select
            className="select select-bordered select-sm"
            value={filterAdded}
            onChange={(e) => setFilterAdded(e.target.value)}
          >
            <option value="all">{t("All")}</option>
            <option value="added">{t("Added")}</option>
            <option value="not_added">{t("Not added")}</option>
          </select>
        </label>
        <button
          id="sync-library-definitions"
          type="button"
          className="btn btn-primary btn-sm"
          disabled={syncing}
          onClick={onSync}
        >
          {syncing ? (
            <>
              <span className="loading loading-spinner loading-xs" /> {t("Syncing...")}
            </>
          ) : (
            <>
              <Icon name="arrow-path" className="h-4 w-4" /> {t("Sync Library")}
            </>
          )}
        </button>
      </div>
      {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
      {loading && <span className="loading loading-spinner" aria-label={t("Loading...")} />}
      {error !== null && error !== undefined && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {definitions && filtered.length === 0 && (
        <p className="py-6 text-center text-sm text-base-content/70">
          {hasFilters
            ? t("No indexers match your filters. Try adjusting your search criteria.")
            : t(
                'No indexer definitions available. Click "Sync Library" to fetch indexers from the repository.',
              )}
        </p>
      )}
      {filtered.length > 0 && (
        <ul id="library-definitions" className="divide-y divide-base-300 rounded-box bg-base-200">
          {filtered.map((definition) => (
            <li
              key={definition.id}
              id={`library-definition-${definition.id}`}
              className="relative flex flex-wrap items-start justify-between gap-3 p-4"
            >
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="font-semibold">{definition.name}</span>
                  <span
                    className={`badge badge-sm badge-outline ${libraryTypeBadgeClass(definition.type)}`}
                  >
                    {libraryTypeLabel(t, definition.type)}
                  </span>
                  {definition.language && (
                    <span className="badge badge-sm badge-ghost">{definition.language}</span>
                  )}
                  {engine && (
                    <VerifiedBadge
                      definition={definition}
                      engine={shownEngine(engine)}
                      verifiedOn={engine.verified_on ?? null}
                    />
                  )}
                </div>
                {definition.description && (
                  <p className="mt-1 text-sm text-base-content/70">{definition.description}</p>
                )}
              </div>
              <div className="flex flex-wrap items-center gap-3">
                {definition.in_library && needsLibraryConfig(definition) && (
                  <span title={t("This indexer requires configuration")} className="inline-flex">
                    <Icon name="exclamation-triangle" className="h-4 w-4 text-warning" />
                  </span>
                )}
                {definition.in_library && definition.health_status !== "unknown" && (
                  <span
                    className={`badge badge-sm badge-outline ${healthStatusBadgeClass(definition.health_status)}`}
                  >
                    {healthStatusLabel(t, definition.health_status)}
                  </span>
                )}
                <label className="flex cursor-pointer items-center gap-2">
                  <span
                    className={`min-w-16 text-right text-xs font-medium ${
                      definition.in_library ? "text-success" : "text-base-content/50"
                    }`}
                  >
                    {definition.in_library ? t("Added") : t("Not added")}
                  </span>
                  <input
                    type="checkbox"
                    className="toggle toggle-success toggle-sm"
                    checked={definition.in_library}
                    aria-label={
                      definition.in_library
                        ? t("Remove %{name}", { name: definition.name })
                        : t("Add %{name}", { name: definition.name })
                    }
                    onChange={() => onToggle(definition)}
                  />
                </label>
                {(definition.type === "private" || definition.type === "semi-private") && (
                  <RowAction
                    id={`configure-library-definition-${definition.id}`}
                    icon="hero-cog-6-tooth"
                    title={t("Configure")}
                    onClick={() => onConfigure(definition)}
                  />
                )}
              </div>
            </li>
          ))}
        </ul>
      )}
      <div className="modal-action">
        <button type="button" className="btn btn-ghost" onClick={onClose}>
          {t("Close")}
        </button>
      </div>
    </Modal>
  );
}

/** The generic form, for a definition that declares no settings. */
const CREDENTIALS: IndexerDefinitionSetting[] = [
  { name: "username", type: "text", label: null, default: null, options: [] },
  { name: "password", type: "password", label: null, default: null, options: [] },
];

function storedConfig(definition: IndexerCardigannDefinition): Record<string, unknown> {
  const { config } = definition;
  return typeof config === "object" && config !== null && !Array.isArray(config)
    ? { ...config }
    : {};
}

/** The stored value as text, else the definition's default. */
function settingValue(config: Record<string, unknown>, setting: IndexerDefinitionSetting): string {
  const stored = config[setting.name];
  if (typeof stored === "string" || typeof stored === "number" || typeof stored === "boolean") {
    return String(stored);
  }
  return setting.default ?? (setting.type === "select" ? (setting.options[0]?.value ?? "") : "");
}

/** `humanize_field_name/1`. */
function humanizeSettingName(name: string): string {
  return name
    .split(/[ _-]/)
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1).toLowerCase())
    .join(" ");
}

/** Prowlarr's `info` and `info_*` settings are notes, not values to save. */
function isNote(setting: IndexerDefinitionSetting) {
  return setting.type.startsWith("info");
}

function SettingField({
  setting,
  value,
  generic,
  onChange,
}: {
  setting: IndexerDefinitionSetting;
  value: string;
  generic: boolean;
  onChange: (value: string) => void;
}) {
  const t = useT();
  const id = useId();
  const label = generic
    ? setting.name === "username"
      ? t("Username")
      : t("Password")
    : setting.label || humanizeSettingName(setting.name);
  if (isNote(setting)) {
    return (
      <div>
        <p className="mb-1 font-medium text-sm">{label}</p>
        <div className="rounded-lg bg-base-300 p-3 text-base-content/70 text-sm break-words">
          {setting.default || t("No additional information")}
        </div>
      </div>
    );
  }
  if (setting.type === "checkbox") {
    return (
      <label className="label cursor-pointer justify-start gap-3">
        <input
          type="checkbox"
          className="checkbox checkbox-primary"
          checked={value === "true"}
          onChange={(e) => onChange(String(e.target.checked))}
        />
        <span className="label-text font-medium">{label}</span>
      </label>
    );
  }
  return (
    <div>
      <label htmlFor={id} className="label-text mb-1 block font-medium">
        {label}
      </label>
      {setting.type === "select" ? (
        <select
          id={id}
          className="select select-bordered w-full"
          value={value}
          onChange={(e) => onChange(e.target.value)}
        >
          {setting.options.map((option) => (
            <option key={option.value} value={option.value}>
              {option.label}
            </option>
          ))}
        </select>
      ) : (
        <input
          id={id}
          type={setting.type === "password" ? "password" : "text"}
          className="input input-bordered w-full"
          value={value}
          placeholder={
            generic
              ? setting.name === "username"
                ? t("Enter your username")
                : t("Enter your password")
              : undefined
          }
          onChange={(e) => onChange(e.target.value)}
        />
      )}
      {setting.name === "cookie" && (
        <p className="label-text-alt mt-1 opacity-70">
          {t("Paste the Cookie request header from a browser that is logged in to this site.")}
        </p>
      )}
    </div>
  );
}

/** `LibraryConfigComponents.library_config_modal/1`. */
export function DefinitionConfigModal({
  definition,
  onClose,
  onSaved,
}: {
  definition: IndexerCardigannDefinition;
  onClose: () => void;
  onSaved: (definition: IndexerCardigannDefinition) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const declared = useQuery(definitionSettingsQuery(definition.id));
  const [edits, setEdits] = useState<Record<string, string>>({});
  const [failure, setFailure] = useState<string | null>(null);
  const [testResult, setTestResult] = useState<IndexerCardigannTestResult | null>(null);

  const generic = declared.data?.length === 0;
  const settings = generic
    ? CREDENTIALS
    : // `info_cookie` and the like only name one of Prowlarr's own help texts.
      (declared.data ?? []).filter((s) => !s.type.startsWith("info_") || s.default);
  const config = storedConfig(definition);
  const currentValue = (setting: IndexerDefinitionSetting) =>
    edits[setting.name] ?? settingValue(config, setting);

  // Elixir stores a checkbox as the text "false", which the template engine
  // counts as set; a boolean turns the option off.
  const buildConfig = () => {
    const next = { ...config };
    for (const setting of settings) {
      if (!isNote(setting)) {
        const value = currentValue(setting);
        next[setting.name] = setting.type === "checkbox" ? value === "true" : value;
      }
    }
    return next;
  };

  const configure = useMutation({
    mutationFn: () => configureDefinition(definition.id, buildConfig()),
    onSuccess: (updated) => {
      void queryClient.invalidateQueries({ queryKey: ["indexers", "definitions"] });
      setFailure(null);
      return updated;
    },
    onError: (err) => setFailure(errorText(err, t("An error occurred"))),
  });

  const test = useMutation({
    mutationFn: async () => {
      const updated = await configure.mutateAsync();
      return testDefinition(updated.id);
    },
    onSuccess: (result) => {
      setTestResult(result);
      void queryClient.invalidateQueries({ queryKey: ["indexers", "definitions"] });
    },
    onError: (err) => setFailure(errorText(err, t("An error occurred"))),
  });

  const submit = (event: FormEvent) => {
    event.preventDefault();
    setFailure(null);
    configure.mutate(undefined, {
      onSuccess: (updated) => onSaved(updated),
    });
  };

  const subtitle = [libraryTypeLabel(t, definition.type), definition.language]
    .filter(Boolean)
    .join(" / ");

  return (
    <Modal
      id="library-indexer-config-modal"
      icon="hero-cog-6-tooth"
      title={t("Configure %{name}", { name: definition.name })}
      subtitle={subtitle}
      onClose={onClose}
    >
      <div role="note" className="alert mb-4">
        <Icon name="information-circle" className="h-5 w-5 shrink-0" />
        <span className="text-sm">
          {definition.type === "private"
            ? t("This indexer requires authentication to search and download torrents.")
            : t("Configure optional settings for this indexer.")}
        </span>
      </div>
      {failure && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{failure}</span>
        </div>
      )}
      <form onSubmit={submit} className="space-y-4">
        <div className="space-y-4 rounded-box bg-base-200 p-3">
          {declared.isPending && <span className="loading loading-spinner" />}
          {declared.isError && (
            <p role="alert" className="text-error text-sm">
              {errorText(declared.error, t("An error occurred"))}
            </p>
          )}
          {settings.map((setting) => (
            <SettingField
              key={setting.name}
              setting={setting}
              value={currentValue(setting)}
              generic={generic}
              onChange={(value) => setEdits((prev) => ({ ...prev, [setting.name]: value }))}
            />
          ))}
        </div>
        {testResult && (
          <div
            role="status"
            className={`alert mt-4 ${testResult.success ? "alert-success" : "alert-error"}`}
          >
            <Icon
              name={testResult.success ? "check-circle" : "x-circle"}
              className="h-5 w-5 shrink-0"
            />
            <div>
              <div className="font-medium">{serverText(testResult.message)}</div>
              {testResult.response_time_ms !== null &&
                testResult.response_time_ms !== undefined && (
                  <div className="text-sm opacity-80">
                    {t("Response time: %{ms}ms", { ms: testResult.response_time_ms })}
                  </div>
                )}
              {testResult.error && (
                <div className="text-sm opacity-80">{serverText(testResult.error)}</div>
              )}
            </div>
          </div>
        )}
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            type="button"
            className="btn btn-outline btn-secondary"
            disabled={!declared.data || configure.isPending || test.isPending}
            onClick={() => {
              setFailure(null);
              setTestResult(null);
              test.mutate();
            }}
          >
            {test.isPending ? (
              <>
                <span className="loading loading-spinner loading-sm" /> {t("Testing...")}
              </>
            ) : (
              <>
                <Icon name="server" className="h-4 w-4" /> {t("Test Connection")}
              </>
            )}
          </button>
          <button
            type="submit"
            className="btn btn-primary"
            disabled={!declared.data || configure.isPending || test.isPending}
          >
            {t("Save")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
