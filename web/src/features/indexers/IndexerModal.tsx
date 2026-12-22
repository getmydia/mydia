import { useMutation, useQuery } from "@tanstack/react-query";
import { type FormEvent, useMemo, useState } from "react";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { errorText, Modal } from "../accounts/adminUi";
import { Icon } from "../system/icons";
import {
  createIndexer,
  type IndexerConfig,
  type IndexerConfigInput,
  type IndexerDetail,
  indexerDetailQuery,
  prowlarrIndexersQuery,
  testUnsavedIndexer,
  updateIndexer,
} from "./api";

function parseOptionalInt(value: string): number | null {
  const trimmed = value.trim();
  if (trimmed === "") {
    return null;
  }
  const parsed = Number(trimmed);
  return Number.isFinite(parsed) ? Math.trunc(parsed) : null;
}

function settingsRecord(detail: IndexerDetail | null): Record<string, unknown> {
  const record: Record<string, unknown> = {};
  const settings = detail?.connection_settings;
  if (typeof settings === "object" && settings !== null && !Array.isArray(settings)) {
    for (const [key, value] of Object.entries(settings)) {
      record[key] = value;
    }
  }
  return record;
}

function initialSettingsValue(detail: IndexerDetail | null, key: string): string {
  const settings = settingsRecord(detail);
  const value = settings[key];
  if (typeof value === "string") {
    return value;
  }
  if (typeof value === "number") {
    return String(value);
  }
  return "";
}

export function IndexerModal({
  indexerId,
  onClose,
  onSaved,
}: {
  indexerId: string | null;
  onClose: () => void;
  onSaved: (saved: IndexerConfig) => void;
}) {
  const t = useT();
  const detail = useQuery({
    ...indexerDetailQuery(indexerId ?? ""),
    enabled: indexerId !== null,
  });

  const icon = indexerId === null ? "hero-plus-circle" : "hero-pencil-square";
  const title = indexerId === null ? t("Add Indexer") : t("Edit Indexer");
  const subtitle =
    indexerId === null ? t("Configure a new search indexer") : t("Update indexer settings");

  if (indexerId !== null && detail.isPending) {
    return (
      <Modal id="indexer-modal" icon={icon} title={title} subtitle={subtitle} onClose={onClose}>
        <div className="flex justify-center py-8">
          {/** biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity) */}
          <span className="loading loading-spinner" aria-label={t("Loading...")} />
        </div>
      </Modal>
    );
  }
  if (indexerId !== null && detail.isError) {
    return (
      <Modal id="indexer-modal" icon={icon} title={title} subtitle={subtitle} onClose={onClose}>
        <div role="alert" className="alert alert-error">
          <span>{errorText(detail.error, t("An error occurred"))}</span>
        </div>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
        </div>
      </Modal>
    );
  }

  return (
    <Modal id="indexer-modal" icon={icon} title={title} subtitle={subtitle} onClose={onClose}>
      <IndexerForm
        key={indexerId ?? "new"}
        existing={indexerId === null ? null : (detail.data ?? null)}
        onCancel={onClose}
        onSaved={onSaved}
      />
    </Modal>
  );
}

function IndexerForm({
  existing,
  onCancel,
  onSaved,
}: {
  existing: IndexerDetail | null;
  onCancel: () => void;
  onSaved: (saved: IndexerConfig) => void;
}) {
  const t = useT();
  const [name, setName] = useState(existing?.name ?? "");
  const [type, setType] = useState(existing?.type ?? "prowlarr");
  const [priority, setPriority] = useState(String(existing?.priority ?? 1));
  const [enabled, setEnabled] = useState(existing?.enabled ?? true);
  const [baseUrl, setBaseUrl] = useState(existing?.base_url ?? "");
  const [apiKey, setApiKey] = useState("");
  const [categories, setCategories] = useState((existing?.categories ?? []).join(", "));
  const [apiPath, setApiPath] = useState(initialSettingsValue(existing, "api_path") || "/api");
  const [timeout, setTimeoutValue] = useState(initialSettingsValue(existing, "timeout"));
  const [rateLimit, setRateLimit] = useState(
    existing?.rate_limit === null || existing?.rate_limit === undefined
      ? ""
      : String(existing.rate_limit),
  );
  // IndexerDetail omits min_post_age_minutes, so an edit leaves it unchanged (the
  // backend keeps the stored value when the field is null).
  const [minPostAge, setMinPostAge] = useState("");
  const [selectedIndexerIds, setSelectedIndexerIds] = useState<string[]>(
    existing?.indexer_ids ?? [],
  );
  const [failure, setFailure] = useState<string | null>(null);
  const [testMessage, setTestMessage] = useState<{ ok: boolean; text: string } | null>(null);

  const isNewznab = type === "newznab";
  const isProwlarr = type === "prowlarr";
  const isNzbCapable = type === "prowlarr" || type === "jackett" || type === "newznab";

  const prowlarr = useQuery(
    prowlarrIndexersQuery(existing?.id ?? "", isProwlarr && existing !== null),
  );
  const prowlarrList = isProwlarr && existing ? prowlarr.data : undefined;
  const selectedSet = useMemo(() => new Set(selectedIndexerIds), [selectedIndexerIds]);

  const buildBody = (): IndexerConfigInput => {
    const settings = settingsRecord(existing);
    if (isNewznab) {
      settings.api_path = apiPath.trim() || "/api";
    }
    if (timeout.trim() === "") {
      delete settings.timeout;
    } else {
      const parsed = Number(timeout);
      if (Number.isFinite(parsed)) {
        settings.timeout = parsed;
      }
    }
    const parsedCategories = categories
      .split(",")
      .map((value) => value.trim())
      .filter((value) => value !== "");
    const key = apiKey.trim();
    return {
      name: name.trim(),
      type,
      enabled,
      priority: parseOptionalInt(priority),
      base_url: baseUrl.trim() === "" ? null : baseUrl.trim(),
      ...(key !== "" && key !== "***" ? { api_key: key } : {}),
      categories: parsedCategories,
      rate_limit: parseOptionalInt(rateLimit),
      connection_settings: settings,
      min_post_age_minutes: isNzbCapable ? parseOptionalInt(minPostAge) : null,
      ...(isProwlarr ? { indexer_ids: selectedIndexerIds } : {}),
    };
  };

  const save = useMutation({
    mutationFn: async () => {
      const body = buildBody();
      return existing ? updateIndexer(existing.id, body) : createIndexer(body);
    },
    onSuccess: onSaved,
    onError: (err) => setFailure(errorText(err, t("An error occurred"))),
  });

  const testConnection = useMutation({
    mutationFn: () => testUnsavedIndexer(buildBody()),
    onSuccess: (health) => {
      if (health?.status === "healthy") {
        const details = (health.details ?? {}) as Record<string, unknown>;
        const version = typeof details.version === "string" ? details.version : "unknown";
        setTestMessage({
          ok: true,
          text: t("Connection successful! Version: %{version}", { version }),
        });
      } else {
        setTestMessage({
          ok: false,
          text: t("Connection failed: %{error}", {
            error: serverText(health?.error || health?.status || "") || t("Unknown error"),
          }),
        });
      }
    },
    onError: (err) => setTestMessage({ ok: false, text: errorText(err, t("An error occurred")) }),
  });

  const submit = (event: FormEvent) => {
    event.preventDefault();
    setFailure(null);
    save.mutate();
  };

  const toggleIndexer = (id: number) => {
    const value = String(id);
    setSelectedIndexerIds((current) =>
      current.includes(value) ? current.filter((v) => v !== value) : [...current, value],
    );
  };

  return (
    <form id="indexer-form" onSubmit={submit} className="space-y-5">
      {failure && (
        <div role="alert" className="alert alert-error">
          <span>{failure}</span>
        </div>
      )}
      <label className="label cursor-pointer justify-end gap-2">
        <span className="label-text text-sm">{t("Enabled")}</span>
        <input
          type="checkbox"
          className="toggle toggle-success toggle-sm"
          checked={enabled}
          onChange={(e) => setEnabled(e.target.checked)}
        />
      </label>
      <div className="grid grid-cols-6 gap-3">
        <label className="form-control col-span-6 md:col-span-3">
          <span className="label-text mb-1 block">{t("Name")}</span>
          <input
            className="input input-bordered w-full"
            value={name}
            required
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        <label className="form-control col-span-3 md:col-span-2">
          <span className="label-text mb-1 block">{t.pt("indexer type", "Type")}</span>
          <select
            className="select select-bordered w-full"
            value={type}
            required
            onChange={(e) => setType(e.target.value)}
          >
            <option value="prowlarr">Prowlarr</option>
            <option value="jackett">Jackett</option>
            <option value="newznab">Newznab</option>
            <option value="public">{t.pt("indexer type", "Public")}</option>
          </select>
        </label>
        <label className="form-control col-span-3 md:col-span-1">
          <span className="label-text mb-1 block">{t("Priority")}</span>
          <input
            type="number"
            min="1"
            className="input input-bordered w-full"
            value={priority}
            onChange={(e) => setPriority(e.target.value)}
          />
        </label>
      </div>

      <div className="divider my-1" />

      <div className="space-y-3">
        <div className="flex items-center gap-2 text-sm font-medium text-base-content/80">
          <Icon name="server" className="h-4 w-4" />
          <span>{t("Connection")}</span>
        </div>
        <div className="grid grid-cols-3 gap-3">
          <label className="form-control col-span-3 md:col-span-2">
            <span className="label-text mb-1 block">{t("Base URL")}</span>
            <input
              className="input input-bordered w-full"
              value={baseUrl}
              placeholder="http://localhost:9696"
              onChange={(e) => setBaseUrl(e.target.value)}
            />
          </label>
          <label className="form-control col-span-3 md:col-span-1">
            <span className="label-text mb-1 block">{t("API Key")}</span>
            <input
              type="password"
              className="input input-bordered w-full"
              value={apiKey}
              placeholder={existing?.api_key === "***" ? "••••••" : t("API key")}
              onChange={(e) => setApiKey(e.target.value)}
            />
          </label>
        </div>
      </div>

      {isNzbCapable && (
        <>
          <div className="divider my-2" />
          <div className="space-y-3">
            <div className="flex items-center gap-2 text-sm font-medium text-base-content/80">
              <Icon name="clock" className="h-4 w-4" />
              <span>{t("Usenet Options")}</span>
            </div>
            <div className="grid grid-cols-3 gap-3">
              <label className="form-control col-span-3 md:col-span-1">
                <span className="label-text mb-1 block">{t("Min post age (minutes)")}</span>
                <input
                  type="number"
                  min="0"
                  className="input input-bordered w-full"
                  value={minPostAge}
                  placeholder="0"
                  onChange={(e) => setMinPostAge(e.target.value)}
                />
              </label>
              <p className="col-span-3 self-end pb-2 text-xs text-base-content/60 md:col-span-2">
                {t(
                  "Filters out NZB results posted within this many minutes. Useful for letting indexers complete article propagation. Leave blank to disable.",
                )}
              </p>
            </div>
            {isNewznab && (
              <div className="form-control w-full">
                <label className="form-control w-full">
                  <span className="label-text mb-1 block">{t("API Path")}</span>
                  <input
                    id="indexer-api-path"
                    className="input input-bordered w-full"
                    value={apiPath}
                    placeholder="/api"
                    onChange={(e) => setApiPath(e.target.value)}
                  />
                </label>
                <span className="mt-1 text-xs text-base-content/60">
                  {t("Newznab endpoint path; usually remains /api.")}
                </span>
              </div>
            )}
          </div>
        </>
      )}

      <div className="divider my-2" />

      <div className="space-y-3">
        <div className="flex items-center gap-2 text-sm font-medium text-base-content/80">
          <Icon name="adjustments-horizontal" className="h-4 w-4" />
          <span>{t("Advanced")}</span>
        </div>
        <div className="grid grid-cols-3 gap-3">
          <div className="form-control col-span-3 md:col-span-2">
            <label className="form-control w-full">
              <span className="label-text mb-1 block">{t("Categories")}</span>
              <input
                className="input input-bordered w-full"
                value={categories}
                placeholder="2000, 5000"
                onChange={(e) => setCategories(e.target.value)}
              />
            </label>
            <span className="mt-1 text-xs text-base-content/60">
              {t("Comma-separated Torznab category ids.")}
            </span>
          </div>
          <label className="form-control col-span-3 md:col-span-1">
            <span className="label-text mb-1 block">{t("Timeout (ms)")}</span>
            <input
              type="number"
              min="0"
              className="input input-bordered w-full"
              value={timeout}
              onChange={(e) => setTimeoutValue(e.target.value)}
            />
          </label>
          <label className="form-control col-span-3 md:col-span-1">
            <span className="label-text mb-1 block">{t("Rate limit")}</span>
            <input
              type="number"
              min="1"
              className="input input-bordered w-full"
              value={rateLimit}
              onChange={(e) => setRateLimit(e.target.value)}
            />
          </label>
        </div>
      </div>

      {isProwlarr && existing && (
        <>
          <div className="divider my-2" />
          <div className="space-y-4">
            <div className="flex items-center gap-2 text-sm font-medium text-base-content/80">
              <Icon name="server" className="h-4 w-4" />
              <span>{t("Indexer Selection")}</span>
            </div>
            <p className="text-sm text-base-content/60">
              {t(
                "Choose which Prowlarr indexers to search. Leave empty to search all enabled indexers.",
              )}
            </p>
            {prowlarr.isPending && (
              <div className="flex items-center justify-center gap-3 rounded-lg bg-base-200 py-8">
                <span className="loading loading-spinner loading-md text-primary" />
                <span className="text-sm text-base-content/70">
                  {t("Loading indexers from Prowlarr...")}
                </span>
              </div>
            )}
            {prowlarr.isError && (
              <div role="alert" className="alert alert-error">
                <div>
                  <p className="font-medium">{t("Failed to load indexers")}</p>
                  <p className="text-sm opacity-80">
                    {errorText(prowlarr.error, t("Unknown error"))}
                  </p>
                </div>
              </div>
            )}
            {prowlarrList && prowlarrList.length === 0 && (
              <div role="alert" className="alert alert-warning">
                <div>
                  <p className="font-medium">{t("No indexers found")}</p>
                  <p className="text-sm opacity-80">
                    {t("Add indexers in your Prowlarr instance first")}
                  </p>
                </div>
              </div>
            )}
            {prowlarrList && prowlarrList.length > 0 && (
              <>
                <div className="flex items-center justify-between rounded-lg bg-base-200 px-4 py-2">
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      className="btn btn-ghost btn-xs"
                      onClick={() =>
                        setSelectedIndexerIds(
                          prowlarrList.filter((i) => i.enabled).map((i) => String(i.id)),
                        )
                      }
                    >
                      {t.pt("selection", "All")}
                    </button>
                    <button
                      type="button"
                      className="btn btn-ghost btn-xs"
                      onClick={() => setSelectedIndexerIds([])}
                    >
                      {t.pt("selection", "None")}
                    </button>
                  </div>
                  <span className="badge badge-primary badge-sm">
                    {t("%{selected}/%{total} selected", {
                      selected: prowlarrList.filter((i) => selectedSet.has(String(i.id))).length,
                      total: prowlarrList.length,
                    })}
                  </span>
                </div>
                <div className="divide-y divide-base-200 rounded-lg border border-base-300">
                  {prowlarrList.map((indexer) => (
                    <label
                      key={indexer.id}
                      className={`flex cursor-pointer items-center gap-3 px-4 py-3 ${
                        indexer.enabled ? "" : "opacity-50"
                      }`}
                    >
                      <input
                        type="checkbox"
                        className="checkbox checkbox-primary checkbox-sm"
                        checked={selectedSet.has(String(indexer.id))}
                        onChange={() => toggleIndexer(indexer.id)}
                      />
                      <span className="flex-1 text-sm font-medium">{indexer.name}</span>
                      <span
                        className={`badge badge-sm ${
                          indexer.protocol === "torrent"
                            ? "badge-primary"
                            : indexer.protocol === "usenet"
                              ? "badge-secondary"
                              : "badge-ghost"
                        }`}
                      >
                        {indexer.protocol}
                      </span>
                      {!indexer.enabled && (
                        <span className="badge badge-warning badge-sm">{t("disabled")}</span>
                      )}
                    </label>
                  ))}
                </div>
              </>
            )}
          </div>
        </>
      )}

      {testMessage && (
        <div role="alert" className={`alert ${testMessage.ok ? "alert-success" : "alert-error"}`}>
          <span>{testMessage.text}</span>
        </div>
      )}

      <div className="modal-action">
        <button type="button" className="btn btn-ghost" onClick={onCancel}>
          {t("Cancel")}
        </button>
        <button
          type="button"
          className="btn btn-ghost"
          disabled={testConnection.isPending}
          onClick={() => testConnection.mutate()}
        >
          {t("Test Connection")}
        </button>
        <button type="submit" className="btn btn-primary" disabled={save.isPending}>
          <Icon name="check-circle" className="h-4 w-4" />
          {t("Save Indexer")}
        </button>
      </div>
    </form>
  );
}
