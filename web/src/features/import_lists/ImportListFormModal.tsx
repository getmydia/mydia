import { useMutation } from "@tanstack/react-query";
import { type FormEvent, useState } from "react";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { ApiFailure, errorText, Modal } from "../accounts/adminUi";
import {
  type CreateImportListInput,
  createImportList,
  type ImportList,
  type QualityProfile,
  type TestConnectionResult,
  testImportListConnection,
  type UpdateImportListInput,
  updateImportList,
} from "./api";
import {
  compatibleMediaTypes,
  configFieldLabel,
  configFieldPlaceholder,
  isMediaType,
  libraryPathOptions,
  listUrlOf,
  mediaTypeLabel,
  mediaTypeOptions,
  requiresConfig,
  SOURCE_OPTIONS,
  SYNC_INTERVAL_OPTIONS,
  type Translate,
  typeLabel,
} from "./labels";

type LibraryPath = components["schemas"]["LibraryPath"];
type Collection = components["schemas"]["CollectionBody"];

function formErrorLines(t: Translate, e: unknown, listType: string): string[] {
  const message = e instanceof ApiFailure ? e.message : "";
  if (!message) {
    return [t("An error occurred")];
  }
  const fields: [string, string][] = [
    ["name ", t("Name")],
    ["list_url ", configFieldLabel(t, listType) || t("Feed URL")],
    ["type ", t("List Source")],
    ["media_type ", t("Media Type")],
    ["sync_interval ", t("Sync Interval")],
    ["library_path_id ", t("Library Path (Optional)")],
    ["quality_profile_id ", t("Quality Profile (Optional)")],
    ["target_collection_id ", t("Target Collection (Optional)")],
  ];
  return message.split("; ").map((part) => {
    for (const [prefix, label] of fields) {
      if (part.startsWith(prefix)) {
        const rest = part.slice(prefix.length);
        return `${label}: ${serverText(rest)}`;
      }
    }
    return serverText(part);
  });
}

export function ImportListFormModal({
  existing,
  qualityProfiles,
  libraryPaths,
  collections,
  onClose,
  onSaved,
}: {
  existing: ImportList | null;
  qualityProfiles: QualityProfile[];
  libraryPaths: LibraryPath[];
  collections: Collection[];
  onClose: () => void;
  onSaved: (mode: "created" | "updated") => void;
}) {
  const t = useT();
  const [name, setName] = useState(existing?.name ?? "");
  const [type, setType] = useState(existing?.type ?? "");
  const [mediaType, setMediaType] = useState<string>(existing?.media_type ?? "movie");
  const [listUrl, setListUrl] = useState(existing ? listUrlOf(existing) : "");
  const [syncInterval, setSyncInterval] = useState(String(existing?.sync_interval ?? 360));
  const [qualityProfileId, setQualityProfileId] = useState(existing?.quality_profile_id ?? "");
  const [libraryPathId, setLibraryPathId] = useState(existing?.library_path_id ?? "");
  const [targetCollectionId, setTargetCollectionId] = useState(
    existing?.target_collection_id ?? "",
  );
  const [autoAdd, setAutoAdd] = useState(existing?.auto_add ?? false);
  const [monitored, setMonitored] = useState(existing?.monitored ?? true);
  const [enabled, setEnabled] = useState(existing?.enabled ?? true);
  const [errors, setErrors] = useState<string[] | null>(null);
  const [testResult, setTestResult] = useState<TestConnectionResult | null>(null);
  const [testError, setTestError] = useState<string | null>(null);

  const effectiveType = existing ? existing.type : type;
  const effectiveMediaType = existing ? existing.media_type : mediaType;
  const showListUrl = requiresConfig(effectiveType);

  const save = useMutation({
    mutationFn: async () => {
      const base = {
        name: name.trim(),
        sync_interval: Number(syncInterval),
        auto_add: autoAdd,
        monitored,
        enabled,
        quality_profile_id: qualityProfileId || null,
        library_path_id: libraryPathId || null,
        target_collection_id: targetCollectionId || null,
      };
      if (existing) {
        const body: UpdateImportListInput = showListUrl
          ? { ...base, list_url: listUrl.trim() }
          : base;
        return updateImportList(existing.id, body);
      }
      const body: CreateImportListInput = {
        ...base,
        type,
        media_type: isMediaType(mediaType) ? mediaType : "movie",
        ...(showListUrl ? { list_url: listUrl.trim() } : {}),
      };
      return createImportList(body);
    },
    onSuccess: () => onSaved(existing ? "updated" : "created"),
    onError: (e) => setErrors(formErrorLines(t, e, effectiveType)),
  });

  const test = useMutation({
    mutationFn: () =>
      testImportListConnection({
        type: effectiveType,
        media_type: isMediaType(effectiveMediaType) ? effectiveMediaType : "movie",
        ...(showListUrl ? { list_url: listUrl.trim() } : {}),
      }),
    onSuccess: (result) => {
      setTestError(null);
      setTestResult(result);
    },
    onError: (e) => {
      setTestResult(null);
      setTestError(errorText(e, t("An error occurred")));
    },
  });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    setErrors(null);
    const problems: string[] = [];
    if (!name.trim()) {
      problems.push(`${t("Name")}: ${t("can't be blank")}`);
    }
    if (!existing && !type.trim()) {
      problems.push(`${t("List Source")}: ${t("can't be blank")}`);
    }
    if (showListUrl && !listUrl.trim()) {
      problems.push(`${configFieldLabel(t, effectiveType)}: ${t("can't be blank")}`);
    }
    if (problems.length > 0) {
      setErrors(problems);
      return;
    }
    save.mutate();
  };

  const pathOptions = libraryPathOptions(
    libraryPaths,
    effectiveMediaType,
    existing?.library_path_id,
  );
  const mediaOptions = mediaTypeOptions(t, existing ? existing.media_type : type);

  return (
    <Modal
      id="import-list-modal"
      icon="hero-queue-list"
      title={existing ? t("Edit Import List") : t("Create Import List")}
      onClose={onClose}
    >
      {errors && (
        <div role="alert" className="alert alert-error mb-4">
          <ul>
            {errors.map((message) => (
              <li key={message}>{message}</li>
            ))}
          </ul>
        </div>
      )}
      <form id="import-list-form" noValidate onSubmit={submit} className="space-y-4">
        <div className="form-control">
          <label htmlFor="import-list-name" className="label-text mb-1 block">
            {t("Name")}
          </label>
          <input
            id="import-list-name"
            type="text"
            className="input input-bordered w-full"
            value={name}
            required
            onChange={(e) => setName(e.target.value)}
          />
        </div>

        {!existing ? (
          <>
            <div className="form-control">
              <label htmlFor="import-list-type" className="label-text mb-1 block">
                {t("List Source")}
              </label>
              <select
                id="import-list-type"
                className="select select-bordered w-full"
                value={type}
                required
                onChange={(e) => {
                  const next = e.target.value;
                  setType(next);
                  const compatible = compatibleMediaTypes(next);
                  const only = compatible.length === 1 ? compatible[0] : undefined;
                  if (only && only !== mediaType) {
                    setMediaType(only);
                  }
                }}
              >
                {SOURCE_OPTIONS.map((option) =>
                  option.group ? (
                    <option key={`group-${option.label}`} value="" disabled>
                      {t(option.label)}
                    </option>
                  ) : (
                    <option key={option.value} value={option.value}>
                      {t(option.label)}
                    </option>
                  ),
                )}
              </select>
            </div>

            {showListUrl && (
              <div className="form-control">
                <label htmlFor="import-list-list-url" className="label-text mb-1 block">
                  {configFieldLabel(t, type)}
                </label>
                <input
                  id="import-list-list-url"
                  type="text"
                  className="input input-bordered w-full"
                  value={listUrl}
                  required
                  placeholder={configFieldPlaceholder(t, type)}
                  onChange={(e) => setListUrl(e.target.value)}
                />
              </div>
            )}

            <div className="form-control">
              <label htmlFor="import-list-media-type" className="label-text mb-1 block">
                {t("Media Type")}
              </label>
              <select
                id="import-list-media-type"
                className="select select-bordered w-full"
                value={mediaType}
                required
                onChange={(e) => setMediaType(e.target.value)}
              >
                {mediaOptions.map((option) => (
                  <option key={option.value} value={option.value}>
                    {option.label}
                  </option>
                ))}
              </select>
            </div>
          </>
        ) : (
          <>
            <div className="form-control">
              <label htmlFor="import-list-type-display" className="label-text mb-1 block">
                {t("List Type")}
              </label>
              <input
                id="import-list-type-display"
                type="text"
                className="input input-bordered w-full"
                value={typeLabel(t, existing.type)}
                disabled
              />
            </div>

            {showListUrl && (
              <div className="form-control">
                <label htmlFor="import-list-list-url" className="label-text mb-1 block">
                  {configFieldLabel(t, existing.type)}
                </label>
                <input
                  id="import-list-list-url"
                  type="text"
                  className="input input-bordered w-full"
                  value={listUrl}
                  placeholder={configFieldPlaceholder(t, existing.type)}
                  onChange={(e) => setListUrl(e.target.value)}
                />
              </div>
            )}

            <div className="form-control">
              <label htmlFor="import-list-media-type-display" className="label-text mb-1 block">
                {t("Media Type")}
              </label>
              <input
                id="import-list-media-type-display"
                type="text"
                className="input input-bordered w-full"
                value={mediaTypeLabel(t, existing.media_type)}
                disabled
              />
            </div>
          </>
        )}

        <div className="form-control">
          <label htmlFor="import-list-sync-interval" className="label-text mb-1 block">
            {t("Sync Interval")}
          </label>
          <select
            id="import-list-sync-interval"
            className="select select-bordered w-full"
            value={syncInterval}
            onChange={(e) => setSyncInterval(e.target.value)}
          >
            {SYNC_INTERVAL_OPTIONS.map((option) => (
              <option key={option.value} value={String(option.value)}>
                {t(option.label)}
              </option>
            ))}
          </select>
        </div>

        <div className="form-control">
          <label htmlFor="import-list-quality-profile" className="label-text mb-1 block">
            {t("Quality Profile (Optional)")}
          </label>
          <select
            id="import-list-quality-profile"
            className="select select-bordered w-full"
            value={qualityProfileId}
            onChange={(e) => setQualityProfileId(e.target.value)}
          >
            <option value="">{t("Select quality profile...")}</option>
            {qualityProfiles.map((profile) => (
              <option key={profile.id} value={profile.id}>
                {profile.name}
              </option>
            ))}
          </select>
        </div>

        <div className="form-control">
          <label htmlFor="import-list-library-path" className="label-text mb-1 block">
            {t("Library Path (Optional)")}
          </label>
          <select
            id="import-list-library-path"
            className="select select-bordered w-full"
            value={libraryPathId}
            onChange={(e) => setLibraryPathId(e.target.value)}
          >
            <option value="">{t("Select library path...")}</option>
            {pathOptions.map((lp) => (
              <option key={lp.id} value={lp.id}>
                {lp.path}
              </option>
            ))}
          </select>
        </div>

        <div className="form-control">
          <label htmlFor="import-list-target-collection" className="label p-0">
            <span className="label-text">{t("Target Collection (Optional)")}</span>
          </label>
          <select
            id="import-list-target-collection"
            className="select select-bordered w-full"
            value={targetCollectionId}
            onChange={(e) => setTargetCollectionId(e.target.value)}
          >
            <option value="">{t.pt("selection", "None")}</option>
            {collections.map((collection) => (
              <option key={collection.id} value={collection.id}>
                {collection.name}
              </option>
            ))}
          </select>
          <p className="mt-1 text-xs text-base-content/50">
            {t("Items will be automatically added to this collection when imported")}
          </p>
        </div>

        <div className="divider text-sm text-base-content/60">{t("Behavior")}</div>

        <div className="flex flex-col gap-3">
          <label className="flex cursor-pointer items-center gap-3">
            <input
              type="checkbox"
              className="checkbox checkbox-sm checkbox-primary"
              aria-label={t("Auto-add to library")}
              checked={autoAdd}
              onChange={(e) => setAutoAdd(e.target.checked)}
            />
            <div>
              <span className="font-medium">{t("Auto-add to library")}</span>
              <p className="text-xs text-base-content/60">
                {t("Automatically add new items without manual approval")}
              </p>
              <p className="text-xs text-warning">
                {t(
                  "Added items appear in your library immediately. When the list is also monitored, they are searched for on indexers and downloaded automatically.",
                )}
              </p>
            </div>
          </label>

          <label className="flex cursor-pointer items-center gap-3">
            <input
              type="checkbox"
              className="checkbox checkbox-sm checkbox-primary"
              aria-label={t("Monitor new items")}
              checked={monitored}
              onChange={(e) => setMonitored(e.target.checked)}
            />
            <div>
              <span className="font-medium">{t("Monitor new items")}</span>
              <p className="text-xs text-base-content/60">
                {t("Automatically search for downloads when items are added")}
              </p>
            </div>
          </label>

          <label className="flex cursor-pointer items-center gap-3">
            <input
              type="checkbox"
              className="checkbox checkbox-sm checkbox-success"
              aria-label={t("Enabled")}
              checked={enabled}
              onChange={(e) => setEnabled(e.target.checked)}
            />
            <div>
              <span className="font-medium">{t("Enabled")}</span>
              <p className="text-xs text-base-content/60">{t("Enable automatic syncing")}</p>
            </div>
          </label>
        </div>

        {(testError || testResult) && (
          <div
            role={testError || (testResult && !testResult.ok) ? "alert" : "status"}
            className={`alert ${testError || (testResult && !testResult.ok) ? "alert-error" : "alert-success"}`}
          >
            <span>
              {testError
                ? testError
                : testResult?.ok
                  ? t("Connection successful: %{count} items found", {
                      count: testResult.item_count,
                    })
                  : (testResult?.error ?? t("An error occurred"))}
            </span>
          </div>
        )}

        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            type="button"
            className="btn btn-outline"
            disabled={test.isPending || !effectiveType}
            onClick={() => test.mutate()}
          >
            {t("Test Connection")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={save.isPending}>
            {existing ? t("Save") : t("Create")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
