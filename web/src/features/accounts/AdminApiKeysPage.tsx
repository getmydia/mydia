import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { useTimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { check, type Flash, FlashBanner, formatDate } from "./adminUi";
import {
  AdminList,
  AdminModal,
  AdminModalActions,
  AdminPage,
  AdminRow,
  EnvLockBadge,
  Field,
  HeroIcon,
  RowAction,
  RowActions,
  SelectField,
} from "./kit";

type Key = components["schemas"]["ApiKey"];
type Confirm = { action: "revoke" | "delete"; key: Key };

const keysQuery = {
  queryKey: ["admin", "api-keys"],
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/accounts/api-keys");
    if (error || !data) {
      throw new Error("could not load API keys", { cause: error });
    }
    return data;
  },
};

export function AdminApiKeysPage() {
  const t = useT();
  const display = useTimeDisplay();
  const queryClient = useQueryClient();
  const keys = useQuery(keysQuery);
  const [flash, setFlash] = useState<Flash | null>(null);
  const [creating, setCreating] = useState(false);
  const [plainKey, setPlainKey] = useState<string | null>(null);
  const [confirm, setConfirm] = useState<Confirm | null>(null);

  useEffect(() => {
    document.title = `${t("Configuration - API Keys")} · Mydia`;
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

  const state = (k: Key) =>
    ({ active: t("Active"), revoked: t("Revoked"), expired: t("Expired") })[k.state];
  const never = t("never");

  return (
    <AdminPage
      page="api_keys"
      count={keys.data?.keys.length}
      actions={
        <button
          id="new-api-key"
          type="button"
          className="btn btn-sm btn-primary"
          onClick={() => setCreating(true)}
        >
          <HeroIcon name="plus" className="w-4 h-4" /> {t.pt("api key", "New")}
        </button>
      }
    >
      <FlashBanner flash={flash} />
      <p className="text-sm text-base-content/70">
        {t(
          "Keys for the Library API at %{path}, sent as the %{header} header. Each key acts as you.",
          {
            path: "/api/library/graphql",
            header: "x-api-key",
          },
        )}
      </p>

      {keys.data?.env_library_key && (
        <div className="bg-base-200 rounded-box">
          <AdminRow
            id="env-library-api-key"
            title={
              <>
                LIBRARY_API_KEY <EnvLockBadge />
              </>
            }
            details={t("Set by LIBRARY_API_KEY. Remove the variable and restart to revoke.")}
          />
        </div>
      )}

      {keys.data && (
        <AdminList
          id="api-keys"
          isEmpty={keys.data.keys.length === 0}
          empty={t("No API keys yet. Create one to use the Library API.")}
        >
          {keys.data.keys.map((key) => (
            <AdminRow
              key={key.id}
              id={`api-key-${key.id}`}
              title={key.name}
              descriptor={
                <>
                  <span className="font-mono">{key.key_prefix}...</span>
                  {" · "}
                  {t("Created %{created} · Last used %{last_used} · Expires %{expires}", {
                    created: formatDate(key.inserted_at, display) ?? never,
                    last_used: formatDate(key.last_used_at, display) ?? never,
                    expires: formatDate(key.expires_at, display) ?? never,
                  })}
                </>
              }
              badges={
                <>
                  <span className="badge badge-sm badge-outline">
                    {key.scope === "library" ? t("Library API") : t("Player API")}
                  </span>
                  <span
                    className={`badge badge-sm ${key.state === "active" ? "badge-success" : "badge-ghost"}`}
                  >
                    {state(key)}
                  </span>
                </>
              }
              actions={
                <RowActions>
                  {key.state === "active" && (
                    <RowAction
                      id={`revoke-api-key-${key.id}`}
                      icon="no-symbol"
                      title={t("Revoke")}
                      onClick={() => setConfirm({ action: "revoke", key })}
                    />
                  )}
                  <RowAction
                    id={`delete-api-key-${key.id}`}
                    icon="trash"
                    title={t("Delete")}
                    destructive
                    onClick={() => setConfirm({ action: "delete", key })}
                  />
                </RowActions>
              }
            />
          ))}
        </AdminList>
      )}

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
        <AdminModal
          id="api-key-confirm-modal"
          tone="error"
          icon={confirm.action === "revoke" ? "no-symbol" : "trash"}
          title={
            confirm.action === "revoke"
              ? t("Revoke '%{name}'?", { name: confirm.key.name })
              : t("Delete '%{name}'?", { name: confirm.key.name })
          }
          onClose={() => setConfirm(null)}
          actions={
            <>
              <button
                id="cancel-api-key-confirm"
                type="button"
                className="btn btn-ghost"
                onClick={() => setConfirm(null)}
              >
                {t("Cancel")}
              </button>
              <button
                id="confirm-api-key-action"
                type="button"
                className="btn btn-error"
                disabled={act.isPending}
                onClick={() => act.mutate(confirm)}
              >
                {confirm.action === "revoke" ? t("Revoke key") : t("Delete key")}
              </button>
            </>
          }
        >
          <p>
            {confirm.action === "revoke"
              ? t("Anything using this key stops working immediately. It stays listed as revoked.")
              : t("Anything using this key stops working immediately, and it leaves this list.")}
          </p>
        </AdminModal>
      )}
    </AdminPage>
  );
}

function CreateKeyModal({
  onClose,
  onCreated,
}: {
  onClose: () => void;
  onCreated: (plainKey: string) => void;
}) {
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
      onCreated(data.plain_key);
    },
    gcTime: 0,
    onError: () => setError(t("Could not create the key")),
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!name.trim()) {
      setError(t("can't be blank"));
    } else {
      create.mutate();
    }
  };

  return (
    <AdminModal
      id="api-key-modal"
      icon="key"
      title={t("New API key")}
      subtitle={t("A key for the Library API")}
      onClose={onClose}
    >
      {error && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{error}</span>
        </div>
      )}
      <form id="api-key-form" onSubmit={submit} noValidate>
        <Field
          type="text"
          label={t("Name")}
          value={name}
          maxLength={100}
          placeholder={t("Home automation")}
          onChange={(e) => setName(e.target.value)}
        />
        <SelectField
          label={t("Expires")}
          value={expiry}
          onChange={(e) => setExpiry(e.target.value)}
          options={[
            [t("Never"), "never"],
            [t("In 30 days"), "30"],
            [t("In 90 days"), "90"],
            [t("In 365 days"), "365"],
          ]}
        />
        <SelectField
          label={t("Scope")}
          defaultValue="library"
          options={[[t("Library API"), "library"]]}
        />
        <AdminModalActions>
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button
            type="submit"
            id="save-api-key"
            className="btn btn-primary"
            disabled={create.isPending}
          >
            {t("Create key")}
          </button>
        </AdminModalActions>
      </form>
    </AdminModal>
  );
}

/** The secret exists only in this component's props: closing it drops the last copy. */
function CreatedKeyModal({ plainKey, onDone }: { plainKey: string; onDone: () => void }) {
  const t = useT();
  return (
    <AdminModal
      id="created-api-key-modal"
      icon="key"
      title={t("Your new API key")}
      subtitle={t("Copy it now. It is shown only once and cannot be recovered.")}
      actions={
        <button
          id="close-created-api-key"
          type="button"
          className="btn btn-primary"
          onClick={onDone}
        >
          {t("Done")}
        </button>
      }
    >
      <div className="join w-full">
        <input
          id="created-api-key"
          type="text"
          readOnly
          value={plainKey}
          className="input join-item w-full font-mono"
          onFocus={(e) => e.currentTarget.select()}
        />
        <button
          id="copy-api-key"
          type="button"
          className="btn join-item"
          title={t("Copy key")}
          onClick={() => void navigator.clipboard?.writeText(plainKey)}
        >
          <HeroIcon name="clipboard-document" className="w-4 h-4" />
        </button>
      </div>
      <div className="alert alert-warning mt-4">
        <HeroIcon name="exclamation-triangle" className="w-5 h-5" />
        <span>
          {t("This key also authenticates on the player API as you. Treat it like your password.")}
        </span>
      </div>
    </AdminModal>
  );
}
