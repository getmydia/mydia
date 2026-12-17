import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { type User, meQuery } from "../../app/auth";
import { useT } from "../../i18n";

export type Flash = { kind: "info" | "error"; text: string };
type Passkey = components["schemas"]["Passkey"];

class ApiFailure extends Error {
  constructor(message: string | undefined, cause: unknown) {
    super(message ?? "", { cause });
  }
}

function message(error: unknown): string | undefined {
  if (error && typeof error === "object" && "error" in error) {
    const body = (error as { error?: { message?: string } }).error;
    return body?.message;
  }
  return undefined;
}

function Modal({ title, id, onClose, children }: { title: string; id: string; onClose: () => void; children: ReactNode }) {
  return (
    <div className="modal modal-open" role="dialog" aria-modal="true" aria-labelledby={id}>
      <div className="modal-box">
        <h3 id={id} className="mb-4 text-lg font-bold">
          {title}
        </h3>
        {children}
      </div>
      <div className="modal-backdrop bg-black/50" onClick={onClose} />
    </div>
  );
}

function b64url(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  let binary = "";
  for (const b of bytes) binary += String.fromCharCode(b);
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function unb64url(value: string): ArrayBuffer {
  const base = value.replace(/-/g, "+").replace(/_/g, "/");
  const padded = base + "=".repeat((4 - (base.length % 4)) % 4);
  const binary = atob(padded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  return bytes.buffer;
}

type CreationOptions = {
  challenge: string;
  rp: { id: string; name: string };
  user: { id: string; name: string; displayName: string };
  pubKeyCredParams: { alg: number; type: "public-key" }[];
  timeout?: number;
  attestation?: AttestationConveyancePreference;
  authenticatorSelection?: AuthenticatorSelectionCriteria;
  excludeCredentials?: { id: string; type: "public-key"; transports?: AuthenticatorTransport[] }[];
};

type CreatedCredential = {
  id: string;
  rawId: string | ArrayBuffer;
  type: string;
  response: { clientDataJSON: ArrayBuffer; attestationObject: ArrayBuffer };
};

function creationOptions(raw: CreationOptions): PublicKeyCredentialCreationOptions {
  return {
    ...raw,
    challenge: unb64url(raw.challenge),
    user: { ...raw.user, id: unb64url(raw.user.id) },
    excludeCredentials: (raw.excludeCredentials ?? []).map((c) => ({ ...c, id: unb64url(c.id) })),
  };
}

function serializeCredential(credential: CreatedCredential) {
  return {
    id: credential.id,
    rawId: typeof credential.rawId === "string" ? credential.rawId : b64url(credential.rawId),
    type: credential.type,
    response: {
      clientDataJSON: b64url(credential.response.clientDataJSON),
      attestationObject: b64url(credential.response.attestationObject),
    },
    clientExtensionResults: {},
  };
}

export function PasskeysSection({ hasPassword, onFlash }: { hasPassword: boolean; onFlash: (f: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const [addOpen, setAddOpen] = useState(false);
  const [password, setPassword] = useState("");
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [renameTarget, setRenameTarget] = useState<Passkey | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<Passkey | null>(null);
  const [deletePassword, setDeletePassword] = useState("");

  const passkeys = useQuery({
    queryKey: ["profile", "passkeys"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/accounts/me/passkeys");
      if (error || !data) throw new ApiFailure(message(error), error);
      return data;
    },
  });

  const refresh = () => queryClient.invalidateQueries({ queryKey: ["profile", "passkeys"] });

  const add = useMutation({
    mutationFn: async () => {
      const options = await api.POST("/api/v1/accounts/me/passkeys/options", {
        body: { password },
      });
      if (options.error || !options.data) throw new ApiFailure(message(options.error), options.error);
      if (typeof navigator === "undefined" || !navigator.credentials?.create) {
        throw new ApiFailure(t("Passkeys are not supported in this browser"), undefined);
      }
      const raw = options.data.publicKey as unknown as CreationOptions;
      const created = (await navigator.credentials.create({ publicKey: creationOptions(raw) })) as
        | CreatedCredential
        | null;
      if (!created) throw new ApiFailure(t("Passkey registration was cancelled"), undefined);
      const { data, error } = await api.POST("/api/v1/accounts/me/passkeys", {
        body: {
          credential: serializeCredential(created) as unknown as components["schemas"]["RegisterPasskeyRequest"]["credential"],
          name: name.trim() || null,
        },
      });
      if (error || !data) throw new ApiFailure(message(error), error);
      return data;
    },
    onSuccess: () => {
      setAddOpen(false);
      setPassword("");
      setName("");
      setError(null);
      void refresh();
      onFlash({ kind: "info", text: t("Passkey added") });
    },
    onError: (e: Error) => setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });

  const rename = useMutation({
    mutationFn: async () => {
      if (!renameTarget) return;
      const { error, response } = await api.PATCH("/api/v1/accounts/me/passkeys/{id}", {
        params: { path: { id: renameTarget.id } },
        body: { name: renameValue.trim() },
      });
      if (!response.ok) throw new ApiFailure(message(error), error);
    },
    onSuccess: () => {
      setRenameTarget(null);
      void refresh();
      onFlash({ kind: "info", text: t("Passkey renamed") });
    },
    onError: (e: Error) => setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });

  const remove = useMutation({
    mutationFn: async () => {
      if (!deleteTarget) return;
      const { error, response } = await api.DELETE("/api/v1/accounts/me/passkeys/{id}", {
        params: { path: { id: deleteTarget.id } },
        body: { password: deletePassword },
      });
      if (!response.ok) throw new ApiFailure(message(error), error);
    },
    onSuccess: () => {
      setDeleteTarget(null);
      setDeletePassword("");
      void refresh();
      onFlash({ kind: "info", text: t("Passkey deleted") });
    },
    onError: (e: Error) => setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });

  const submitAdd = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    add.mutate();
  };

  return (
    <section id="passkeys-section" aria-labelledby="passkeys-title" className="mt-6 border-t border-base-300 pt-4">
      <div className="flex items-center justify-between">
        <h3 id="passkeys-title" className="font-medium">
          {t("Passkeys")}
        </h3>
        {hasPassword && (
          <button
            type="button"
            className="btn btn-sm btn-outline"
            onClick={() => {
              setError(null);
              setAddOpen(true);
            }}
          >
            {t("Add passkey")}
          </button>
        )}
      </div>
      <p className="mb-3 mt-1 text-sm text-base-content/60">
        {t("Sign in with a passkey instead of your password.")}
      </p>
      {passkeys.data && passkeys.data.length === 0 && (
        <p className="text-sm text-base-content/60">{t("No passkeys yet.")}</p>
      )}
      <ul className="divide-y divide-base-300 rounded-box bg-base-200">
        {(passkeys.data ?? []).map((passkey) => (
          <li key={passkey.id} data-passkey={passkey.id} className="flex items-center justify-between gap-3 p-3">
            <div className="min-w-0">
              <p className="truncate font-medium">{passkey.name}</p>
              <p className="truncate text-xs text-base-content/60">{passkey.rp_id}</p>
            </div>
            <div className="flex shrink-0 gap-1">
              <button
                type="button"
                className="btn btn-ghost btn-xs"
                onClick={() => {
                  setError(null);
                  setRenameTarget(passkey);
                  setRenameValue(passkey.name);
                }}
              >
                {t("Rename")}
              </button>
              {hasPassword && (
                <button
                  type="button"
                  className="btn btn-ghost btn-xs text-error"
                  onClick={() => {
                    setError(null);
                    setDeleteTarget(passkey);
                  }}
                >
                  {t("Delete")}
                </button>
              )}
            </div>
          </li>
        ))}
      </ul>

      {addOpen && (
        <Modal title={t("Add passkey")} id="passkey-add-title" onClose={() => setAddOpen(false)}>
          {error && <div role="alert" className="alert alert-error mb-4"><span>{error}</span></div>}
          <form onSubmit={submitAdd} className="space-y-4">
            <label className="form-control w-full">
              <span className="label-text mb-1 block">{t("Current Password")}</span>
              <input
                type="password"
                required
                autoComplete="current-password"
                className="input input-bordered w-full"
                value={password}
                onChange={(e) => setPassword(e.target.value)}
              />
            </label>
            <label className="form-control w-full">
              <span className="label-text mb-1 block">{t("Passkey name")}</span>
              <input
                className="input input-bordered w-full"
                placeholder={t("Laptop")}
                value={name}
                onChange={(e) => setName(e.target.value)}
              />
            </label>
            <div className="modal-action">
              <button type="button" className="btn btn-ghost" onClick={() => setAddOpen(false)}>
                {t("Cancel")}
              </button>
              <button type="submit" className="btn btn-primary" disabled={add.isPending}>
                {t("Add passkey")}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {renameTarget && (
        <Modal title={t("Rename passkey")} id="passkey-rename-title" onClose={() => setRenameTarget(null)}>
          {error && <div role="alert" className="alert alert-error mb-4"><span>{error}</span></div>}
          <form
            onSubmit={(e) => {
              e.preventDefault();
              setError(null);
              rename.mutate();
            }}
            className="space-y-4"
          >
            <label className="form-control w-full">
              <span className="label-text mb-1 block">{t("Passkey name")}</span>
              <input
                className="input input-bordered w-full"
                value={renameValue}
                onChange={(e) => setRenameValue(e.target.value)}
              />
            </label>
            <div className="modal-action">
              <button type="button" className="btn btn-ghost" onClick={() => setRenameTarget(null)}>
                {t("Cancel")}
              </button>
              <button type="submit" className="btn btn-primary" disabled={rename.isPending}>
                {t("Save")}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {deleteTarget && (
        <Modal title={t("Delete passkey")} id="passkey-delete-title" onClose={() => setDeleteTarget(null)}>
          {error && <div role="alert" className="alert alert-error mb-4"><span>{error}</span></div>}
          <p className="mb-4">{t("Remove %{name}? Confirm with your password.", { name: deleteTarget.name })}</p>
          <form
            onSubmit={(e) => {
              e.preventDefault();
              setError(null);
              remove.mutate();
            }}
            className="space-y-4"
          >
            <label className="form-control w-full">
              <span className="label-text mb-1 block">{t("Current Password")}</span>
              <input
                type="password"
                required
                autoComplete="current-password"
                className="input input-bordered w-full"
                value={deletePassword}
                onChange={(e) => setDeletePassword(e.target.value)}
              />
            </label>
            <div className="modal-action">
              <button type="button" className="btn btn-ghost" onClick={() => setDeleteTarget(null)}>
                {t("Cancel")}
              </button>
              <button type="submit" className="btn btn-error" disabled={remove.isPending}>
                {t("Delete")}
              </button>
            </div>
          </form>
        </Modal>
      )}
    </section>
  );
}

export function OidcSection({
  user,
  oidcEnabled,
  onFlash,
}: {
  user: User;
  oidcEnabled: boolean;
  onFlash: (f: Flash) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!oidcEnabled || user.auth_type === "oidc") return null;
  const unlink = async () => {
    setBusy(true);
    setError(null);
    try {
      const request = new Request(new URL("/auth/oidc/link", window.location.origin).toString(), {
        method: "DELETE",
        headers: { "x-mydia-csrf": "1" },
        credentials: "same-origin",
      });
      const response = await fetch(request);
      if (!response.ok) throw new Error(t("Could not unlink your OpenID Connect account"));
      queryClient.setQueryData<User | null>(meQuery.queryKey, (current) =>
        current ? { ...current, auth_type: "local" } : current,
      );
      onFlash({ kind: "info", text: t("OpenID Connect account unlinked") });
    } catch {
      setError(t("Could not unlink your OpenID Connect account"));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section id="oidc-section" aria-labelledby="oidc-title" className="mt-6 border-t border-base-300 pt-4">
      <h3 id="oidc-title" className="font-medium">
        {t("OpenID Connect")}
      </h3>
      {error && <div role="alert" className="alert alert-error my-3"><span>{error}</span></div>}
      {user.auth_type === "local" ? (
        <>
          <p className="mb-3 mt-1 text-sm text-base-content/60">
            {t("Link your account to sign in with OpenID Connect.")}
          </p>
          <form method="post" action="/auth/oidc/link">
            <button type="submit" className="btn btn-outline">
              {t("Link OpenID Connect account")}
            </button>
          </form>
        </>
      ) : (
        <>
          <p className="mb-3 mt-1 text-sm text-base-content/60">
            {t("Your account is linked to OpenID Connect and can also sign in with your password.")}
          </p>
          <button type="button" className="btn btn-outline" disabled={busy} onClick={() => void unlink()}>
            {t("Unlink OpenID Connect account")}
          </button>
        </>
      )}
    </section>
  );
}
