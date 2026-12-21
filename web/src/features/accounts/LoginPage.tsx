import { useQuery, useQueryClient } from "@tanstack/react-query";
import { getRouteApi, useRouter } from "@tanstack/react-router";
import { type FormEvent, useState } from "react";
import { api } from "../../api/client";
import { safeNext, signedIn, useBootstrap } from "../../app/auth";
import { useT } from "../../i18n";
import { AuthCard } from "./AuthCard";
import { HeroIcon } from "./kit";
import { authErrorMessage, errorCode } from "./messages";
import { passkeyErrorMessage, passkeysSupported, runPasskeyAssertion } from "./passkey";

const route = getRouteApi("/auth/login");

export function LoginPage() {
  const t = useT();
  const { next, error: errorParam } = route.useSearch();
  const router = useRouter();
  const queryClient = useQueryClient();
  const bootstrap = useBootstrap();
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [passkeyError, setPasskeyError] = useState<string | null>(null);
  const [passkeyBusy, setPasskeyBusy] = useState(false);

  // The signed `mydia_flash` cookie an OIDC callback failure leaves carries
  // `AuthController.format_errors/1`'s detail; the endpoint verifies and
  // clears it.
  const flash = useQuery({
    queryKey: ["auth-flash"],
    queryFn: async () => {
      const { data } = await api.GET("/api/v1/accounts/flash");
      return data?.errors ?? null;
    },
    retry: false,
    staleTime: 0,
    gcTime: 0,
  });
  const flashError = flash.data
    ? t("Authentication failed: %{errors}", { errors: flash.data })
    : null;
  const shown = error ?? flashError ?? authErrorMessage(t, errorParam);

  async function passkeySignIn() {
    setPasskeyBusy(true);
    setPasskeyError(null);
    try {
      await runPasskeyAssertion("/auth/passkey/options", "/auth/passkey/login");
      const { data } = await api.GET("/api/v1/accounts/me");
      if (!data) {
        throw new Error("could not load the signed-in user");
      }
      signedIn(queryClient, data);
      await router.navigate({ href: safeNext(next) });
    } catch (e) {
      setPasskeyError(passkeyErrorMessage(t, e));
    } finally {
      setPasskeyBusy(false);
    }
  }

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const { data, error, response } = await api.POST("/api/v1/accounts/session", {
        body: { username, password },
      });
      if (!data) {
        const code = response.status === 429 ? "rate_limited" : (errorCode(error) ?? "internal");
        setError(authErrorMessage(t, code));
        return;
      }
      if (data.totp_required || !data.user) {
        await router.navigate({ to: "/auth/login/totp", search: next ? { next } : {} });
        return;
      }
      signedIn(queryClient, data.user);
      await router.navigate({ href: safeNext(next) });
    } catch {
      setError(authErrorMessage(t, "internal"));
    } finally {
      setBusy(false);
    }
  }

  const localEnabled = bootstrap.data?.local_enabled ?? true;
  return (
    <AuthCard title="Mydia">
      <h2 id="login-heading" className="card-title text-2xl font-bold">
        {t("Sign In")}
      </h2>
      <p className="mb-4 text-sm text-base-content/70">
        {t("Sign in with your username and password.")}
      </p>

      {shown && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{shown}</span>
        </div>
      )}

      {localEnabled && (
        <form id="login-form" onSubmit={submit}>
          <div className="form-control">
            <label className="label" htmlFor="user_username">
              <span className="label-text">{t("Username")}</span>
            </label>
            <input
              type="text"
              id="user_username"
              name="username"
              className="input input-bordered w-full"
              autoComplete="username webauthn"
              required
              // biome-ignore lint/a11y/noAutofocus: mirrors Elixir markup (UI parity)
              autoFocus
              value={username}
              onChange={(e) => setUsername(e.target.value)}
            />
          </div>
          <div className="form-control mt-4">
            <label className="label" htmlFor="user_password">
              <span className="label-text">{t("Password")}</span>
            </label>
            <input
              type="password"
              id="user_password"
              name="password"
              className="input input-bordered w-full"
              autoComplete="current-password"
              required
              value={password}
              onChange={(e) => setPassword(e.target.value)}
            />
          </div>
          <div className="form-control mt-6">
            <button type="submit" className="btn btn-primary w-full" disabled={busy}>
              {t("Log In")}
            </button>
          </div>
        </form>
      )}

      {bootstrap.data?.passkeys_available && passkeysSupported() && (
        <div id="passkey-login-section" className="mt-4">
          <div className="divider text-xs text-base-content/60">{t("or")}</div>
          <button
            type="button"
            id="passkey-login"
            className="btn btn-outline w-full"
            disabled={passkeyBusy}
            onClick={() => void passkeySignIn()}
          >
            <HeroIcon name="finger-print" className="w-5 h-5" /> {t("Sign in with a passkey")}
          </button>
          {passkeyError && (
            <p id="passkey-login-error" role="alert" className="mt-2 text-sm text-error">
              {passkeyError}
            </p>
          )}
        </div>
      )}

      {bootstrap.data?.oidc_enabled && (
        <>
          {localEnabled && (
            <div className="divider">{t.pt("divider between login options", "OR")}</div>
          )}
          <div className="text-center">
            <a href="/auth/oidc" className="btn btn-outline btn-secondary w-full">
              {t("Log in with OIDC")}
            </a>
          </div>
        </>
      )}
    </AuthCard>
  );
}
