import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { ApiFailure, check, type Flash, FlashBanner } from "../accounts/adminUi";
import { AdminPage } from "../small_admin/AdminPage";
import { Hero } from "../small_admin/Hero";
import {
  AdminList,
  AdminModal,
  AdminModalActions,
  AdminRow,
  EnvLockBadge,
  FormInput,
  FormSelect,
  RowAction,
  RowActions,
  useEnvReadOnlyReason,
} from "../small_admin/kit";

type Translate = ReturnType<typeof useT>;
type Provider = components["schemas"]["SubtitleProvider"];
type ProviderType = components["schemas"]["SubtitleProviderTypeOption"];
type Input = components["schemas"]["SubtitleProviderInput"];

export const providersKey = ["admin", "subtitle-providers"] as const;

export const providersQuery = {
  queryKey: providersKey,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/subtitles/providers");
    if (error || !data) {
      throw new Error("could not load subtitle providers", { cause: error });
    }
    return data;
  },
};

const typesQuery = {
  queryKey: ["admin", "subtitle-provider-types"] as const,
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/subtitles/provider-types");
    if (error || !data) {
      throw new Error("could not load provider types", { cause: error });
    }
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
      const label =
        field === "name"
          ? t("Name")
          : field === "type"
            ? t.pt("subtitle provider", "Type")
            : t("Priority");
      const known: Record<string, string> = {
        "can't be blank": t("can't be blank"),
        "has already been taken": t("has already been taken"),
        "is invalid": t("is invalid"),
        "must be greater than or equal to 0": t("must be greater than or equal to %{number}", {
          number: 0,
        }),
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
    "Cannot toggle a runtime-configured provider from the UI": t(
      "Cannot toggle a runtime-configured provider from the UI",
    ),
    "Cannot delete a built-in or runtime provider": t(
      "Cannot delete a built-in or runtime provider",
    ),
    "Cannot edit a runtime-configured provider. Configure it in the database instead.": t(
      "Cannot edit a runtime-configured provider. Configure it in the database instead.",
    ),
  };
  return sentences[message] ?? message;
}

function failure(t: Translate, e: unknown, fallback: string): string[] {
  const message = e instanceof ApiFailure ? e.message : "";
  if (!message) {
    return [fallback];
  }
  return message.split("; ").map((m) => errorText(t, m));
}

export function SubtitleProvidersPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const providers = useQuery(providersQuery);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [editing, setEditing] = useState<Provider | "new" | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - Subtitle Providers")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: providersKey });

  const toggle = useMutation({
    mutationFn: async (p: Provider) => {
      const { error, response } = await api.POST(
        "/api/v1/subtitles/providers/{id}/toggle",
        idParam(p.id),
      );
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
      const { data, error, response } = await api.POST(
        "/api/v1/subtitles/providers/{id}/test",
        idParam(p.id),
      );
      check(response.ok, error);
      return data;
    },
    onSuccess: (result) => {
      if (result?.valid) {
        setFlash({ kind: "info", text: t("Provider configuration is valid") });
      } else {
        setFlash({ kind: "error", text: errorText(t, result?.message ?? "") });
      }
    },
    onError: (e) =>
      setFlash({ kind: "error", text: failure(t, e, t("An error occurred")).join(" ") }),
  });

  const remove = useMutation({
    mutationFn: async (p: Provider) => {
      const { error, response } = await api.DELETE(
        "/api/v1/subtitles/providers/{id}",
        idParam(p.id),
      );
      check(response.ok, error);
    },
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Subtitle provider deleted") });
      void refresh();
    },
    onError: (e) => {
      setFlash({ kind: "error", text: failure(t, e, t("Failed to delete provider")).join(" ") });
      void refresh();
    },
  });

  const confirmDelete = (p: Provider) => {
    if (window.confirm(t("Are you sure you want to delete this subtitle provider?"))) {
      remove.mutate(p);
    }
  };

  return (
    <AdminPage
      page="subtitle_providers"
      count={providers.data?.length ?? 0}
      actions={
        <button
          id="subtitle-provider-add"
          type="button"
          className="btn btn-sm btn-primary"
          onClick={() => setEditing("new")}
        >
          <Hero name="plus" className="w-4 h-4" /> {t("New")}
        </button>
      }
    >
      <FlashBanner flash={flash} />
      {providers.isError && (
        <div role="alert" className="alert alert-error">
          <span>{t("An error occurred")}</span>
        </div>
      )}
      {providers.data && (
        <AdminList
          id="subtitle-providers"
          items={providers.data}
          empty={t(
            "No subtitle providers configured yet. Built-in providers appear here on a fresh install.",
          )}
          row={(p) => (
            <ProviderRow
              key={p.id}
              provider={p}
              togglePending={toggle.isPending}
              onToggle={() => toggle.mutate(p)}
              onTest={() => test.mutate(p)}
              onEdit={() => {
                // `edit_subtitle_provider` for a registry row: the form opens prefilled and saving creates the row.
                if (p.source === "registry") {
                  setFlash({
                    kind: "info",
                    text: t(
                      "Saving will create a database-managed configuration for this provider",
                    ),
                  });
                }
                setEditing(p);
              }}
              onDelete={() => confirmDelete(p)}
            />
          )}
        />
      )}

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
    </AdminPage>
  );
}

function formatType(type: string): string {
  return type.charAt(0).toUpperCase() + type.slice(1).toLowerCase();
}

function ProviderRow({
  provider: p,
  togglePending,
  onToggle,
  onTest,
  onEdit,
  onDelete,
}: {
  provider: Provider;
  togglePending: boolean;
  onToggle: () => void;
  onTest: () => void;
  onEdit: () => void;
  onDelete: () => void;
}) {
  const t = useT();
  const envReason = useEnvReadOnlyReason();
  const runtime = p.source === "runtime";
  const registry = p.source === "registry";
  const quota = p.quota_remaining == null ? t("unknown") : String(p.quota_remaining);
  const vars = { priority: p.priority, quota };
  return (
    <AdminRow
      id={`subtitle-provider-row-${p.type}`}
      title={
        <>
          {p.name}
          {runtime && <EnvLockBadge />}
          {registry && (
            <span
              className="sm:tooltip"
              data-tip={t("Built-in default. Saving an edit creates a database row.")}
            >
              <span className="badge badge-ghost badge-xs">{t("Default")}</span>
            </span>
          )}
        </>
      }
      descriptor={
        p.available
          ? t("Priority: %{priority} · Quota: %{quota} · Circuit: available", vars)
          : t("Priority: %{priority} · Quota: %{quota} · Circuit: open", vars)
      }
      badges={
        <>
          <span className="badge badge-sm badge-outline">{formatType(p.type)}</span>
          <span className={`badge badge-sm ${p.enabled ? "badge-success" : "badge-ghost"}`}>
            {p.enabled ? t("Enabled") : t("Disabled")}
          </span>
          <span className={`badge badge-sm ${p.available ? "badge-success" : "badge-error"}`}>
            {p.available ? t.pt("health status", "Healthy") : t("Circuit open")}
          </span>
          <input
            id={`subtitle-provider-toggle-${p.id.replace(/[^A-Za-z0-9_-]/g, "-")}`}
            type="checkbox"
            className="toggle toggle-success toggle-sm"
            aria-label={
              p.enabled
                ? t("Disable %{name}", { name: p.name })
                : t("Enable %{name}", { name: p.name })
            }
            checked={p.enabled}
            disabled={runtime || togglePending}
            onChange={onToggle}
          />
        </>
      }
      actions={
        <RowActions>
          <RowAction icon="signal" title={t("Test configuration")} onClick={onTest} />
          <RowAction
            icon="pencil"
            title={t("Edit")}
            disabled={runtime}
            disabledReason={runtime && envReason}
            onClick={onEdit}
          />
          <RowAction
            icon="trash"
            title={t("Delete")}
            destructive
            disabled={registry || runtime}
            disabledReason={
              (registry || runtime) && t("Built-in and environment providers cannot be deleted")
            }
            onClick={onDelete}
          />
        </RowActions>
      }
    />
  );
}

function credentialsHint(t: Translate, type: string): string {
  if (type === "subdl") {
    return t("SubDL requires an API key.");
  }
  if (type === "opensubtitles") {
    return t("OpenSubtitles requires an API key, a username and a password.");
  }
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
      if (apiKey !== "" || !existing) {
        body.api_key = apiKey;
      }
      if (password !== "" || !existing) {
        body.password = password;
      }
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
    <AdminModal
      id="subtitle-provider-modal"
      icon={existing ? "pencil-square" : "plus-circle"}
      title={existing ? t("Edit Subtitle Provider") : t("Add Subtitle Provider")}
      subtitle={
        existing ? t("Update provider settings") : t("Configure a subtitle search provider")
      }
      onClose={onClose}
      headerAside={
        <label className="label cursor-pointer gap-2">
          <span className="label-text text-sm">{t("Enabled")}</span>
          <input
            type="checkbox"
            className="toggle toggle-success toggle-sm"
            checked={enabled}
            onChange={(e) => setEnabled(e.target.checked)}
          />
        </label>
      }
    >
      {errors && (
        <div role="alert" className="alert alert-error mb-4">
          <ul>
            {errors.map((m) => (
              <li key={m}>{m}</li>
            ))}
          </ul>
        </div>
      )}
      <form id="subtitle-provider-form" onSubmit={submit} noValidate>
        <div className="space-y-5">
          <div className="grid grid-cols-6 gap-3">
            <div className="col-span-6 md:col-span-3">
              <FormInput
                type="text"
                label={t("Name")}
                required
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </div>
            <div className="col-span-3 md:col-span-2">
              <FormSelect
                label={t.pt("subtitle provider", "Type")}
                required
                value={type}
                onChange={(e) => setType(e.target.value)}
              >
                {options.map((o) => (
                  <option key={o.type} value={o.type}>
                    {o.name}
                  </option>
                ))}
              </FormSelect>
            </div>
            <div className="col-span-3 md:col-span-1">
              <FormInput
                type="number"
                label={t("Priority")}
                value={priority}
                onChange={(e) => setPriority(e.target.value)}
              />
            </div>
          </div>

          <div className="divider my-1" />

          <div className="space-y-3">
            <div className="flex items-center gap-2 text-sm font-medium text-base-content/80">
              <Hero name="key" className="w-4 h-4" />
              <span>{t("Credentials")}</span>
            </div>
            <p className="text-sm text-base-content/60">{credentialsHint(t, type)}</p>
            <FormInput
              type="password"
              label={t("API Key")}
              value={apiKey}
              placeholder={secretPlaceholder(existing?.has_api_key) ?? t("API key")}
              onChange={(e) => setApiKey(e.target.value)}
            />
            <FormInput
              type="text"
              label={t("Username")}
              value={username}
              onChange={(e) => setUsername(e.target.value)}
            />
            <FormInput
              type="password"
              label={t("Password")}
              value={password}
              placeholder={secretPlaceholder(existing?.has_password)}
              onChange={(e) => setPassword(e.target.value)}
            />
          </div>
        </div>

        <AdminModalActions>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary gap-2" disabled={save.isPending}>
            <Hero name="check" className="w-4 h-4" /> {t("Save Provider")}
          </button>
        </AdminModalActions>
      </form>
    </AdminModal>
  );
}
