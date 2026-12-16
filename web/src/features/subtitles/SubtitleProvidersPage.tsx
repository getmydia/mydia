import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { ApiFailure, type Flash, FlashBanner, Modal, check } from "../accounts/adminUi";

type Translate = ReturnType<typeof useT>;
type Provider = components["schemas"]["SubtitleProvider"];
type ProviderType = components["schemas"]["SubtitleProviderTypeOption"];
type Input = components["schemas"]["SubtitleProviderInput"];

export const providersKey = ["admin", "subtitle-providers"] as const;

export const providersQuery = {
  queryKey: providersKey,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/subtitles/providers");
    if (error || !data) throw new Error("could not load subtitle providers", { cause: error });
    return data;
  },
};

const typesQuery = {
  queryKey: ["admin", "subtitle-provider-types"] as const,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/subtitles/provider-types");
    if (error || !data) throw new Error("could not load provider types", { cause: error });
    return data;
  },
  staleTime: Number.POSITIVE_INFINITY,
};

const idParam = (id: string) => ({ params: { path: { id } } });

const FIELDS = ["name", "type", "priority"] as const;

/** One server error (`<field> <message>` or a sentence) as Elixir words it. */
function errorText(t: Translate, message: string): string {
  for (const field of FIELDS) {
    if (message.startsWith(`${field} `)) {
      const rest = message.slice(field.length + 1);
      const label = field === "name" ? t("Name") : field === "type" ? t.pt("subtitle provider", "Type") : t("Priority");
      const known: Record<string, string> = {
        "can't be blank": t("can't be blank"),
        "has already been taken": t("has already been taken"),
        "is invalid": t("is invalid"),
        "must be greater than or equal to 0": t("must be greater than or equal to %{number}", { number: 0 }),
      };
      return `${label}: ${known[rest] ?? rest}`;
    }
  }
  const sentences: Record<string, string> = {
    "SubDL requires an API key": t("SubDL requires an API key."),
    "OpenSubtitles requires an API key, a username and a password": t(
      "OpenSubtitles requires an API key, a username and a password.",
    ),
    "Provider not found": t("Provider not found"),
    "Cannot toggle a runtime-configured provider from the UI": t("Cannot toggle a runtime-configured provider from the UI"),
    "Cannot delete a built-in or runtime provider": t("Cannot delete a built-in or runtime provider"),
    "Cannot edit a runtime-configured provider. Configure it in the database instead.": t(
      "Cannot edit a runtime-configured provider. Configure it in the database instead.",
    ),
  };
  return sentences[message] ?? message;
}

function failure(t: Translate, e: unknown, fallback: string): string[] {
  const message = e instanceof ApiFailure ? e.message : "";
  if (!message) return [fallback];
  return message.split("; ").map((m) => errorText(t, m));
}

export function SubtitleProvidersPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const providers = useQuery(providersQuery);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [editing, setEditing] = useState<Provider | "new" | null>(null);
  const [deleting, setDeleting] = useState<Provider | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Subtitle Providers")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: providersKey });

  const toggle = useMutation({
    mutationFn: async (p: Provider) => {
      const { error, response } = await api.POST("/api/v1/subtitles/providers/{id}/toggle", idParam(p.id));
      check(response.ok, error);
    },
    onSuccess: () => void refresh(),
    onError: (e) => {
      setFlash({ kind: "error", text: failure(t, e, t("Failed to update provider")).join(" ") });
      void refresh();
    },
  });

  const test = useMutation({
    mutationFn: async (p: Provider) => {
      const { data, error, response } = await api.POST("/api/v1/subtitles/providers/{id}/test", idParam(p.id));
      check(response.ok, error);
      return data;
    },
    onSuccess: (result) => {
      if (result?.valid) setFlash({ kind: "info", text: t("Provider configuration is valid") });
      else setFlash({ kind: "error", text: errorText(t, result?.message ?? "") });
    },
    onError: (e) => setFlash({ kind: "error", text: failure(t, e, t("An error occurred")).join(" ") }),
  });

  const remove = useMutation({
    mutationFn: async (p: Provider) => {
      const { error, response } = await api.DELETE("/api/v1/subtitles/providers/{id}", idParam(p.id));
      check(response.ok, error);
    },
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Subtitle provider deleted") });
      setDeleting(null);
      void refresh();
    },
    onError: (e) => {
      setFlash({ kind: "error", text: failure(t, e, t("Failed to delete provider")).join(" ") });
      setDeleting(null);
      void refresh();
    },
  });

  const readOnlyTip = t("Configured via environment variables (read-only)");
  const deleteTip = t("Built-in and environment providers cannot be deleted");

  return (
    <div className="space-y-4 p-4">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <h1 className="text-3xl font-bold">{t("Subtitle Providers")}</h1>
        <button
          id="subtitle-provider-add"
          type="button"
          className="btn btn-sm btn-primary"
          onClick={() => setEditing("new")}
        >
          {t("New")}
        </button>
      </div>
      <FlashBanner flash={flash} />
      {providers.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {providers.data && providers.data.length === 0 && (
        <p className="text-base-content/70">
          {t("No subtitle providers configured yet. Built-in providers appear here on a fresh install.")}
        </p>
      )}
      <ul className="divide-y divide-base-300 rounded-box bg-base-200" id="subtitle-providers">
        {providers.data?.map((p) => {
          const runtime = p.source === "runtime";
          const registry = p.source === "registry";
          const quota = p.quota_remaining == null ? t("unknown") : String(p.quota_remaining);
          // Ids hold `::` and spaces; DOM ids and aria-labelledby need neither.
          const key = p.id.replace(/[^A-Za-z0-9_-]/g, "-");
          const nameId = `subtitle-provider-name-${key}`;
          const labelled = (action: string) => ({
            id: `subtitle-provider-${action}-${key}`,
            "aria-labelledby": `subtitle-provider-${action}-${key} ${nameId}`,
          });
          return (
            <li key={p.id} id={`subtitle-provider-row-${p.type}`} className="flex flex-wrap items-center justify-between gap-2 p-4">
              <div className="min-w-0">
                <div className="font-semibold">
                  <span id={nameId}>{p.name}</span>{" "}
                  {runtime && (
                    <span className="badge badge-primary badge-xs" title={readOnlyTip}>
                      ENV
                    </span>
                  )}
                  {registry && (
                    <span className="badge badge-ghost badge-xs" title={t("Built-in default. Saving an edit creates a database row.")}>
                      {t("Default")}
                    </span>
                  )}
                </div>
                <div className="text-sm text-base-content/70">
                  {p.available
                    ? t("Priority: %{priority} · Quota: %{quota} · Circuit: available", { priority: p.priority, quota })
                    : t("Priority: %{priority} · Quota: %{quota} · Circuit: open", { priority: p.priority, quota })}
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <span className="badge badge-sm badge-outline">{p.type}</span>
                <span className={`badge badge-sm ${p.enabled ? "badge-success" : "badge-ghost"}`}>
                  {p.enabled ? t("Enabled") : t("Disabled")}
                </span>
                <span className={`badge badge-sm ${p.available ? "badge-success" : "badge-error"}`}>
                  {p.available ? t.pt("health status", "Healthy") : t("Circuit open")}
                </span>
                <input
                  id={`subtitle-provider-toggle-${key}`}
                  type="checkbox"
                  className="toggle toggle-success toggle-sm"
                  aria-label={p.enabled ? t("Disable %{name}", { name: p.name }) : t("Enable %{name}", { name: p.name })}
                  checked={p.enabled}
                  disabled={runtime || toggle.isPending}
                  onChange={() => toggle.mutate(p)}
                />
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  {...labelled("test")}
                  onClick={() => test.mutate(p)}
                >
                  {t("Test configuration")}
                </button>
                <span title={runtime ? readOnlyTip : undefined}>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm"
                    {...labelled("edit")}
                    disabled={runtime}
                    onClick={() => setEditing(p)}
                  >
                    {t("Edit")}
                  </button>
                </span>
                <span title={runtime || registry ? deleteTip : undefined}>
                  <button
                    type="button"
                    className="btn btn-ghost btn-sm text-error"
                    {...labelled("delete")}
                    disabled={runtime || registry}
                    onClick={() => setDeleting(p)}
                  >
                    {t("Delete")}
                  </button>
                </span>
              </div>
            </li>
          );
        })}
      </ul>

      {editing && (
        <ProviderModal
          existing={editing === "new" ? null : editing}
          onClose={() => setEditing(null)}
          onSaved={() => {
            setEditing(null);
            setFlash({ kind: "info", text: t("Subtitle provider saved successfully") });
            void refresh();
          }}
        />
      )}
      {deleting && (
        <Modal id="subtitle-provider-delete" title={t("Are you sure you want to delete this subtitle provider?")} onClose={() => setDeleting(null)}>
          <p className="font-semibold">{deleting.name}</p>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setDeleting(null)}>
              {t("Cancel")}
            </button>
            <button type="button" className="btn btn-error" disabled={remove.isPending} onClick={() => remove.mutate(deleting)}>
              {t("Delete")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}

function credentialsHint(t: Translate, type: string): string {
  if (type === "subdl") return t("SubDL requires an API key.");
  if (type === "opensubtitles") return t("OpenSubtitles requires an API key, a username and a password.");
  return t("This provider needs no credentials. Leave these fields blank.");
}

function ProviderModal({
  existing,
  onClose,
  onSaved,
}: {
  existing: Provider | null;
  onClose: () => void;
  onSaved: () => void;
}) {
  const t = useT();
  const types = useQuery(typesQuery);
  const [name, setName] = useState(existing?.name ?? "");
  const [type, setType] = useState<string>(existing?.type ?? "relay");
  const [priority, setPriority] = useState(String(existing?.priority ?? 0));
  const [enabled, setEnabled] = useState(existing?.enabled ?? true);
  const [apiKey, setApiKey] = useState("");
  const [username, setUsername] = useState(existing?.username ?? "");
  const [password, setPassword] = useState("");
  const [errors, setErrors] = useState<string[] | null>(null);

  const save = useMutation({
    mutationFn: async () => {
      const body: Input = {
        name: name.trim(),
        type,
        enabled,
        priority: priority.trim() === "" ? 0 : Number(priority),
        username,
      };
      // A stored secret is never shown: a blank field keeps it.
      if (apiKey !== "" || !existing) body.api_key = apiKey;
      if (password !== "" || !existing) body.password = password;
      const { error, response } = existing
        ? await api.PATCH("/api/v1/subtitles/providers/{id}", { ...idParam(existing.id), body })
        : await api.POST("/api/v1/subtitles/providers", { body });
      check(response.ok, error);
    },
    onSuccess: onSaved,
    onError: (e) => setErrors(failure(t, e, t("An error occurred"))),
  });

  const submit = (e: FormEvent) => {
    e.preventDefault();
    setErrors(null);
    save.mutate();
  };

  const options: ProviderType[] = types.data ?? [];
  const secretPlaceholder = (set: boolean | undefined) => (set ? "••••••••" : undefined);

  return (
    <Modal
      id="subtitle-provider-modal"
      title={existing ? t("Edit Subtitle Provider") : t("Add Subtitle Provider")}
      subtitle={existing ? t("Update provider settings") : t("Configure a subtitle search provider")}
      onClose={onClose}
    >
      {existing?.source === "registry" && (
        <div role="status" className="alert alert-info mb-4">
          <span>{t("Saving will create a database-managed configuration for this provider")}</span>
        </div>
      )}
      {errors && (
        <div role="alert" className="alert alert-error mb-4">
          <ul>
            {errors.map((m) => (
              <li key={m}>{m}</li>
            ))}
          </ul>
        </div>
      )}
      <form onSubmit={submit} noValidate className="space-y-4">
        <label className="label cursor-pointer justify-end gap-2">
          <span className="label-text text-sm">{t("Enabled")}</span>
          <input type="checkbox" className="toggle toggle-success toggle-sm" checked={enabled} onChange={(e) => setEnabled(e.target.checked)} />
        </label>
        <div className="grid grid-cols-6 gap-3">
          <label className="form-control col-span-6 md:col-span-3">
            <span className="label-text mb-1 block">{t("Name")}</span>
            <input className="input input-bordered w-full" value={name} required onChange={(e) => setName(e.target.value)} />
          </label>
          <label className="form-control col-span-3 md:col-span-2">
            <span className="label-text mb-1 block">{t.pt("subtitle provider", "Type")}</span>
            <select className="select select-bordered w-full" value={type} onChange={(e) => setType(e.target.value)}>
              {options.map((o) => (
                <option key={o.type} value={o.type}>
                  {o.name}
                </option>
              ))}
            </select>
          </label>
          <label className="form-control col-span-3 md:col-span-1">
            <span className="label-text mb-1 block">{t("Priority")}</span>
            <input type="number" className="input input-bordered w-full" value={priority} onChange={(e) => setPriority(e.target.value)} />
          </label>
        </div>
        <div className="divider my-1" />
        <div className="space-y-3">
          <div className="text-sm font-medium text-base-content/80">{t("Credentials")}</div>
          <p className="text-sm text-base-content/60">{credentialsHint(t, type)}</p>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("API Key")}</span>
            <input
              type="password"
              className="input input-bordered w-full"
              value={apiKey}
              placeholder={secretPlaceholder(existing?.has_api_key) ?? t("API key")}
              onChange={(e) => setApiKey(e.target.value)}
            />
          </label>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Username")}</span>
            <input className="input input-bordered w-full" value={username} onChange={(e) => setUsername(e.target.value)} />
          </label>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Password")}</span>
            <input
              type="password"
              className="input input-bordered w-full"
              value={password}
              placeholder={secretPlaceholder(existing?.has_password)}
              onChange={(e) => setPassword(e.target.value)}
            />
          </label>
        </div>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={save.isPending}>
            {t("Save Provider")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
