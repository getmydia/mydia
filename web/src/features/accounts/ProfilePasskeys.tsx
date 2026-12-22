import { queryOptions, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { meQuery, type User } from "../../app/auth";
import { useTimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { formatDate } from "./adminUi";
import { HeroIcon } from "./kit";
import { authErrorMessage } from "./messages";
import {
  type CreatedCredential,
  type CreationOptions,
  decodeCreationOptions,
  encodeRegistration,
  passkeysSupported,
} from "./passkey";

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

const passkeysQuery = queryOptions({
  queryKey: ["profile", "passkeys"],
  queryFn: async () => {
    const { data, error } = await api.GET("/api/v1/accounts/me/passkeys");
    if (error || !data) {
      throw new ApiFailure(message(error), error);
    }
    return data;
  },
});

function Modal({
  title,
  id,
  onClose,
  children,
}: {
  title: string;
  id: string;
  onClose: () => void;
  children: ReactNode;
}) {
  return (
    <div className="modal modal-open" role="dialog" aria-modal="true" aria-labelledby={id}>
      <div className="modal-box">
        <h3 id={id} className="mb-4 text-lg font-bold">
          {title}
        </h3>
        {children}
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop bg-black/50" onClick={onClose} />
    </div>
  );
}

export function PasskeysSection({
  hasPassword,
  onFlash,
}: {
  hasPassword: boolean;
  onFlash: (f: Flash) => void;
}) {
  const t = useT();
  const display = useTimeDisplay();
  const queryClient = useQueryClient();
  const [addOpen, setAddOpen] = useState(false);
  const [password, setPassword] = useState("");
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [renameTarget, setRenameTarget] = useState<Passkey | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [deleteTarget, setDeleteTarget] = useState<Passkey | null>(null);
  const [deletePassword, setDeletePassword] = useState("");

  const passkeys = useQuery(passkeysQuery);

  const refresh = () => queryClient.invalidateQueries({ queryKey: ["profile", "passkeys"] });

  const add = useMutation({
    mutationFn: async () => {
      const options = await api.POST("/api/v1/accounts/me/passkeys/options", {
        body: { password },
      });
      if (options.error || !options.data) {
        throw new ApiFailure(message(options.error), options.error);
      }
      if (typeof navigator === "undefined" || !navigator.credentials?.create) {
        throw new ApiFailure(t("Passkeys are not supported in this browser"), undefined);
      }
      const raw = options.data.publicKey as unknown as CreationOptions;
      const created = (await navigator.credentials.create({
        publicKey: decodeCreationOptions(raw),
      })) as CreatedCredential | null;
      if (!created) {
        throw new ApiFailure(t("Passkey registration was cancelled"), undefined);
      }
      const { data, error } = await api.POST("/api/v1/accounts/me/passkeys", {
        body: {
          credential: encodeRegistration(
            created,
          ) as unknown as components["schemas"]["RegisterPasskeyRequest"]["credential"],
          name: name.trim() || null,
        },
      });
      if (error || !data) {
        throw new ApiFailure(message(error), error);
      }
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
    onError: (e: Error) =>
      setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });

  const rename = useMutation({
    mutationFn: async () => {
      if (!renameTarget) {
        return;
      }
      const { error, response } = await api.PATCH("/api/v1/accounts/me/passkeys/{id}", {
        params: { path: { id: renameTarget.id } },
        body: { name: renameValue.trim() },
      });
      if (!response.ok) {
        throw new ApiFailure(message(error), error);
      }
    },
    onSuccess: () => {
      setRenameTarget(null);
      void refresh();
      onFlash({ kind: "info", text: t("Passkey renamed") });
    },
    onError: (e: Error) =>
      setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });

  const remove = useMutation({
    mutationFn: async () => {
      if (!deleteTarget) {
        return;
      }
      const { error, response } = await api.DELETE("/api/v1/accounts/me/passkeys/{id}", {
        params: { path: { id: deleteTarget.id } },
        body: { password: deletePassword },
      });
      if (!response.ok) {
        throw new ApiFailure(message(error), error);
      }
    },
    onSuccess: () => {
      setDeleteTarget(null);
      setDeletePassword("");
      void refresh();
      onFlash({ kind: "info", text: t("Passkey deleted") });
    },
    onError: (e: Error) =>
      setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });

  const submitAdd = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    add.mutate();
  };

  return (
    <div id="passkeys" className="mt-6 border-t border-base-300 pt-6">
      <h3 className="font-semibold flex items-center gap-2 mb-2">
        <HeroIcon name="finger-print" className="w-5 h-5" /> {t("Passkeys")}
      </h3>

      {passkeys.data && passkeys.data.length === 0 && (
        <p id="passkey-2fa-note" className="text-base-content/70 mb-4">
          {t(
            "Sign in with your fingerprint, face or device PIN instead of a password. Once you add a passkey, signing in with your password will also ask for it (or your authenticator code).",
          )}
        </p>
      )}

      {passkeys.data && passkeys.data.length > 0 && (
        <ul className="divide-y divide-base-300 mb-4">
          {passkeys.data.map((passkey) => (
            <li
              key={passkey.id}
              id={`passkey-${passkey.id}`}
              data-passkey={passkey.id}
              className="flex flex-wrap items-center gap-3 py-2"
            >
              <div className="flex-1 min-w-0">
                <div className="font-medium truncate">{passkey.name}</div>
                <div className="text-xs text-base-content/60">
                  {t("Works at %{site} · Added %{added} · Last used %{last_used}", {
                    site: passkey.rp_id,
                    added: formatDate(passkey.inserted_at, display) ?? t("never"),
                    last_used: formatDate(passkey.last_used_at, display) ?? t("never"),
                  })}
                </div>
              </div>
              <button
                type="button"
                id={`passkey-rename-${passkey.id}`}
                className="btn btn-ghost btn-sm"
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
                  id={`passkey-delete-${passkey.id}`}
                  className="btn btn-ghost btn-sm text-error"
                  onClick={() => {
                    setError(null);
                    setDeleteTarget(passkey);
                  }}
                >
                  {t("Remove")}
                </button>
              )}
            </li>
          ))}
        </ul>
      )}

      {hasPassword &&
        (passkeysSupported() ? (
          <button
            type="button"
            id="add-passkey"
            className="btn btn-outline"
            onClick={() => {
              setError(null);
              setAddOpen(true);
            }}
          >
            <HeroIcon name="plus" className="w-4 h-4" /> {t("Add a passkey")}
          </button>
        ) : (
          <p id="passkey-unsupported" className="text-sm text-base-content/60">
            {t(
              "Adding a passkey needs a browser that supports them and a secure (https) address for Mydia.",
            )}
          </p>
        ))}

      {addOpen && (
        <Modal title={t("Add a passkey")} id="passkey-add-title" onClose={() => setAddOpen(false)}>
          {error && (
            <div role="alert" className="alert alert-error mb-4">
              <span>{error}</span>
            </div>
          )}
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
                {t("Continue")}
              </button>
            </div>
          </form>
        </Modal>
      )}

      {renameTarget && (
        <Modal
          title={t("Rename passkey")}
          id="passkey-rename-title"
          onClose={() => setRenameTarget(null)}
        >
          {error && (
            <div role="alert" className="alert alert-error mb-4">
              <span>{error}</span>
            </div>
          )}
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
        <Modal
          title={t("Remove passkey")}
          id="passkey-delete-title"
          onClose={() => setDeleteTarget(null)}
        >
          {error && (
            <div role="alert" className="alert alert-error mb-4">
              <span>{error}</span>
            </div>
          )}
          <p className="mb-4">
            {t("Remove %{name}? You won't be able to sign in with it again.", {
              name: deleteTarget.name,
            })}
          </p>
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
                {t("Remove")}
              </button>
            </div>
          </form>
        </Modal>
      )}
    </div>
  );
}

/** The code a redirect back to the profile carries, `/profile?error=<code>`. */
function redirectedError(response: Response): string | null {
  return response.url ? new URL(response.url).searchParams.get("error") : null;
}

/** The profile's "Single sign-on" section: link, unlink, or why unlinking is refused. */
export function OidcSection({
  user,
  oidcEnabled,
  localEnabled,
  onFlash,
}: {
  user: User;
  oidcEnabled: boolean;
  localEnabled: boolean;
  onFlash: (f: Flash) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  // Without a password, a passkey is the only other way to sign in.
  const passkeys = useQuery({
    ...passkeysQuery,
    enabled: oidcEnabled && user.auth_type === "oidc",
  });
  if (!oidcEnabled) {
    return null;
  }
  const unlink = async () => {
    if (!window.confirm(t("Unlink SSO from your account?"))) {
      return;
    }
    setBusy(true);
    try {
      const request = new Request(new URL("/auth/oidc/link", window.location.origin).toString(), {
        method: "DELETE",
        headers: { "x-mydia-csrf": "1" },
        credentials: "same-origin",
      });
      const response = await fetch(request);
      const code = redirectedError(response);
      if (code || !response.ok) {
        onFlash({
          kind: "error",
          text:
            authErrorMessage(t, code ?? "invalid", "profile") ??
            t("SSO could not be unlinked. Please try again."),
        });
        return;
      }
      queryClient.setQueryData<User | null>(meQuery.queryKey, (current) =>
        current ? { ...current, auth_type: "local" } : current,
      );
      onFlash({ kind: "info", text: t("SSO has been unlinked from your account.") });
    } catch {
      onFlash({ kind: "error", text: t("SSO could not be unlinked. Please try again.") });
    } finally {
      setBusy(false);
    }
  };
  const blocker = !localEnabled
    ? t("Local sign-in is disabled on this server, so SSO cannot be unlinked.")
    : user.auth_type === "oidc" && !passkeys.data?.length
      ? t("Your sign-in is managed by your SSO provider, so it cannot be unlinked.")
      : null;
  return (
    <div id="sso-link-section" className="mt-6 pt-6 border-t border-base-300">
      <h3 className="font-semibold mb-1">{t("Single sign-on")}</h3>
      {user.auth_type === "local" ? (
        <>
          <p className="text-base-content/70 mb-3">
            {t("Sign in with your SSO provider as well as your password.")}
          </p>
          <form method="post" action="/auth/oidc/link">
            <button type="submit" id="link-sso-btn" className="btn btn-outline btn-sm">
              <HeroIcon name="link" className="w-4 h-4" /> {t("Link SSO account")}
            </button>
          </form>
        </>
      ) : (
        <>
          <p className="text-base-content/70 mb-3">
            {t("Your account is linked to your SSO provider.")}
          </p>
          {blocker ? (
            <p id="sso-unlink-blocked" className="text-sm text-base-content/60">
              {blocker}
            </p>
          ) : (
            <button
              type="button"
              id="unlink-sso-btn"
              className="btn btn-outline btn-sm"
              disabled={busy}
              onClick={() => void unlink()}
            >
              <HeroIcon name="link-slash" className="w-4 h-4" /> {t("Unlink SSO")}
            </button>
          )}
        </>
      )}
    </div>
  );
}
