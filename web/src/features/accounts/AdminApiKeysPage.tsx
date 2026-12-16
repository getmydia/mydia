import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useT } from "../../i18n";
import { type Flash, FlashBanner, Modal, check, formatDate } from "./adminUi";

type Key = components["schemas"]["ApiKey"];
type Confirm = { action: "revoke" | "delete"; key: Key };

const keysQuery = {
  queryKey: ["admin", "api-keys"],
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/accounts/api-keys");
    if (error || !data) throw new Error("could not load API keys", { cause: error });
    return data;
  },
};

export function AdminApiKeysPage() {
  const t = useT();
  const queryClient = useQueryClient();
  const keys = useQuery(keysQuery);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [creating, setCreating] = useState(false);
  const [plainKey, setPlainKey] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<Confirm | null>(null);

  useEffect(() => {
    document.title = `${t("API Keys")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: keysQuery.queryKey });

  const act = useMutation({
    mutationFn: async ({ action, key }: Confirm) => {
      const params = { params: { path: { id: key.id } } };
      if (action === "revoke") {
        const { error, response } = await api.POST("/api/v1/accounts/api-keys/{id}/revoke", params);
        check(response.ok, error);
      } else {
        const { error, response } = await api.DELETE("/api/v1/accounts/api-keys/{id}", params);
        check(response.ok, error);
      }
    },
    onSuccess: (_, { action }) => {
      setFlash({ kind: "info", text: action === "revoke" ? t("Key revoked") : t("Key deleted") });
      setConfirm(null);
      void refresh();
    },
    onError: () => {
      setFlash({ kind: "error", text: t("Could not update the key") });
      setConfirm(null);
      void refresh();
    },
  });

  const state = (k: Key) => ({ active: t("Active"), revoked: t("Revoked"), expired: t("Expired") })[k.state];
  const never = t("never");

  return (
    <div className="space-y-4 p-4">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <h1 className="text-3xl font-bold">{t("Administration")}</h1>
        <button type="button" className="btn btn-sm btn-primary" onClick={() => setCreating(true)}>
          {t.pt("api key", "New")}
        </button>
      </div>
      <FlashBanner flash={flash} />
      <p className="text-sm text-base-content/70">
        {t("Keys for the Library API at %{path}, sent as the %{header} header. Each key acts as you.", {
          path: "/api/library/graphql",
          header: "x-api-key",
        })}
      </p>

      {keys.data?.env_library_key && (
        <div className="rounded-box bg-base-200 p-4" id="env-library-api-key">
          <div className="font-semibold">
            LIBRARY_API_KEY <span className="badge badge-ghost badge-sm">env</span>
          </div>
          <div className="text-sm text-base-content/70">
            {t("Set by LIBRARY_API_KEY. Remove the variable and restart to revoke.")}
          </div>
        </div>
      )}

      {keys.data && keys.data.keys.length === 0 && (
        <p className="text-base-content/70">{t("No API keys yet. Create one to use the Library API.")}</p>
      )}
      <ul className="divide-y divide-base-300 rounded-box bg-base-200">
        {keys.data?.keys.map((key) => (
          <li key={key.id} className="flex flex-wrap items-center justify-between gap-2 p-4">
            <div className="min-w-0">
              <div className="font-semibold">{key.name}</div>
              <div className="text-sm text-base-content/70">
                <span className="font-mono">{key.key_prefix}...</span> ·{" "}
                {t("Created %{created} · Last used %{last_used} · Expires %{expires}", {
                  created: formatDate(key.inserted_at) ?? never,
                  last_used: formatDate(key.last_used_at) ?? never,
                  expires: formatDate(key.expires_at) ?? never,
                })}
              </div>
            </div>
            <div className="flex items-center gap-2">
              <span className="badge badge-sm badge-outline">
                {key.scope === "library" ? t("Library API") : t("Player API")}
              </span>
              <span className={`badge badge-sm ${key.state === "active" ? "badge-success" : "badge-ghost"}`}>
                {state(key)}
              </span>
              {key.state === "active" && (
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  aria-label={t("Revoke")}
                  title={t("Revoke")}
                  onClick={() => setConfirm({ action: "revoke", key })}
                >
                  {t("Revoke")}
                </button>
              )}
              <button
                type="button"
                className="btn btn-ghost btn-sm text-error"
                aria-label={t("Delete")}
                title={t("Delete")}
                onClick={() => setConfirm({ action: "delete", key })}
              >
                {t("Delete")}
              </button>
            </div>
          </li>
        ))}
      </ul>

      {creating && (
        <CreateKeyModal
          onClose={() => setCreating(false)}
          onCreated={(plain) => {
            setCreating(false);
            setPlainKey(plain);
            setFlash(null);
            void refresh();
          }}
        />
      )}
      {plainKey && <CreatedKeyModal plainKey={plainKey} onDone={() => setPlainKey(null)} />}
      {confirm && (
        <Modal
          id="api-key-confirm"
          title={
            confirm.action === "revoke"
              ? t("Revoke '%{name}'?", { name: confirm.key.name })
              : t("Delete '%{name}'?", { name: confirm.key.name })
          }
          onClose={() => setConfirm(null)}
        >
          <p>
            {confirm.action === "revoke"
              ? t("Anything using this key stops working immediately. It stays listed as revoked.")
              : t("Anything using this key stops working immediately, and it leaves this list.")}
          </p>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={() => setConfirm(null)}>
              {t("Cancel")}
            </button>
            <button type="button" className="btn btn-error" disabled={act.isPending} onClick={() => act.mutate(confirm)}>
              {confirm.action === "revoke" ? t("Revoke key") : t("Delete key")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}

function CreateKeyModal({ onClose, onCreated }: { onClose: () => void; onCreated: (plainKey: string) => void }) {
  const t = useT();
  const [name, setName] = useState("");
  const [expiry, setExpiry] = useState("never");
  const [error, setError] = useState<string | null>(null);

  const create = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/accounts/api-keys", {
        body: { name: name.trim(), expires_in_days: expiry === "never" ? null : Number(expiry) },
      });
      check(response.ok && !!data, error);
      // The secret goes to component state, never into the mutation cache.
      onCreated(data!.plain_key);
    },
    gcTime: 0,
    onError: () => setError(t("Could not create the key")),
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!name.trim()) setError(t("can't be blank"));
    else create.mutate();
  };

  return (
    <Modal id="api-key" title={t("New API key")} subtitle={t("A key for the Library API")} onClose={onClose}>
      {error && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{error}</span>
        </div>
      )}
      <form onSubmit={submit} noValidate className="space-y-4">
        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Name")}</span>
          <input
            className="input input-bordered w-full"
            value={name}
            maxLength={100}
            placeholder={t("Home automation")}
            onChange={(e) => setName(e.target.value)}
          />
        </label>
        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Expires")}</span>
          <select className="select select-bordered w-full" value={expiry} onChange={(e) => setExpiry(e.target.value)}>
            <option value="never">{t("Never")}</option>
            <option value="30">{t("In 30 days")}</option>
            <option value="90">{t("In 90 days")}</option>
            <option value="365">{t("In 365 days")}</option>
          </select>
        </label>
        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Scope")}</span>
          <select className="select select-bordered w-full" defaultValue="library">
            <option value="library">{t("Library API")}</option>
          </select>
        </label>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={create.isPending}>
            {t("Create key")}
          </button>
        </div>
      </form>
    </Modal>
  );
}

/** The secret exists only in this component's props: closing it drops the last copy. */
function CreatedKeyModal({ plainKey, onDone }: { plainKey: string; onDone: () => void }) {
  const t = useT();
  return (
    <Modal
      id="created-api-key"
      title={t("Your new API key")}
      subtitle={t("Copy it now. It is shown only once and cannot be recovered.")}
    >
      <div className="join w-full">
        <input
          id="created-api-key"
          readOnly
          value={plainKey}
          aria-label={t("Your new API key")}
          className="input join-item w-full font-mono"
          onFocus={(e) => e.currentTarget.select()}
        />
        <button
          type="button"
          className="btn join-item"
          title={t("Copy key")}
          aria-label={t("Copy key")}
          onClick={() => void navigator.clipboard?.writeText(plainKey)}
        >
          {t("Copy key")}
        </button>
      </div>
      <div role="note" className="alert alert-warning mt-4">
        <span>{t("This key also authenticates on the player API as you. Treat it like your password.")}</span>
      </div>
      <div className="modal-action">
        <button type="button" className="btn btn-primary" onClick={onDone}>
          {t("Done")}
        </button>
      </div>
    </Modal>
  );
}
