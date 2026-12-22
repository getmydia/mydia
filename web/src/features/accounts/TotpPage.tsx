import { useQuery, useQueryClient } from "@tanstack/react-query";
import { getRouteApi, Link, useRouter } from "@tanstack/react-router";
import { type FormEvent, useEffect, useState } from "react";
import { api } from "../../api/client";
import { safeNext, signedIn } from "../../app/auth";
import { useT } from "../../i18n";
import { AuthCard } from "./AuthCard";
import { HeroIcon } from "./kit";
import { authErrorMessage, errorCode } from "./messages";
import { passkeyErrorMessage, runPasskeyAssertion } from "./passkey";

const route = getRouteApi("/auth/login/totp");

class PendingSignInError extends Error {
  constructor(readonly code: string | undefined) {
    super("no pending sign-in");
  }
}

/**
 * The second sign-in step: a TOTP or recovery code for the pending sign-in
 * held in the server's pending cookie.
 */
export function TotpPage() {
  const t = useT();
  // `?error=<code>` comes from the no-JS form post (`POST /auth/login/totp`).
  const { next, error: errorParam } = route.useSearch();
  const router = useRouter();
  const queryClient = useQueryClient();
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [passkeyError, setPasskeyError] = useState<string | null>(null);
  const [passkeyBusy, setPasskeyBusy] = useState(false);
  const shown = error ?? authErrorMessage(t, errorParam);

  // What the pending account can use (`SessionController.render_totp/3`):
  // the code form only with an authenticator app, the passkey button only
  // with a passkey for this host. Without a valid pending sign-in Elixir
  // redirects to the login page (with a flash once it expired).
  const pending = useQuery({
    queryKey: ["pending-sign-in"],
    queryFn: async () => {
      const { data, error } = await api.GET("/api/v1/accounts/session/pending");
      if (!data) {
        throw new PendingSignInError(errorCode(error));
      }
      return data;
    },
    retry: false,
    staleTime: 0,
    gcTime: 0,
  });
  const abandoned = pending.error instanceof PendingSignInError ? pending.error : null;
  useEffect(() => {
    if (!abandoned) {
      return;
    }
    void router.navigate({
      to: "/auth/login",
      search: {
        ...(next ? { next } : {}),
        ...(abandoned.code === "sign_in_expired" ? { error: "sign_in_expired" } : {}),
      },
      replace: true,
    });
  }, [abandoned, next, router]);
  const totpEnabled = pending.data?.totp_enabled ?? false;
  const passkeyAvailable = pending.data?.passkey_available ?? false;

  async function passkeySecondFactor() {
    setPasskeyBusy(true);
    setPasskeyError(null);
    try {
      await runPasskeyAssertion("/auth/login/totp/passkey-options", "/auth/login/totp/passkey");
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
      const { data, error, response } = await api.POST("/api/v1/accounts/session/totp", {
        body: { code: code.trim() },
      });
      if (!data) {
        const c = response.status === 429 ? "rate_limited" : (errorCode(error) ?? "internal");
        setError(authErrorMessage(t, c));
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

  return (
    <AuthCard title="Mydia">
      <h2 className="card-title text-2xl font-bold">{t("Verify it's you")}</h2>

      {shown && (
        <div role="alert" id="totp-error" className="alert alert-error mb-4">
          <span>{shown}</span>
        </div>
      )}

      {passkeyAvailable && (
        <>
          <div id="passkey-second-factor-section" className="mb-2">
            <p className="mb-4 text-sm text-base-content/70">{t("Use one of your passkeys.")}</p>
            <button
              type="button"
              id="passkey-second-factor"
              className="btn btn-primary w-full"
              disabled={passkeyBusy}
              onClick={() => void passkeySecondFactor()}
            >
              <HeroIcon name="finger-print" className="w-5 h-5" /> {t("Use a passkey")}
            </button>
            {passkeyError && (
              <p id="passkey-second-factor-error" role="alert" className="mt-2 text-sm text-error">
                {passkeyError}
              </p>
            )}
          </div>
          {totpEnabled && <div className="divider text-xs text-base-content/60">{t("or")}</div>}
        </>
      )}

      {totpEnabled && (
        <>
          <p className="mb-4 text-sm text-base-content/70">
            {t(
              "Enter the 6-digit code from your authenticator app, or one of your recovery codes.",
            )}
          </p>

          <form id="totp-form" onSubmit={submit}>
            <div className="form-control">
              <label className="label" htmlFor="totp-code">
                <span className="label-text">{t("Authentication code")}</span>
              </label>
              <input
                type="text"
                id="totp-code"
                name="code"
                className="input input-bordered w-full text-center font-mono text-lg tracking-widest"
                autoComplete="one-time-code"
                autoCapitalize="off"
                spellCheck={false}
                maxLength={24}
                required
                // biome-ignore lint/a11y/noAutofocus: mirrors Elixir markup (UI parity)
                autoFocus
                value={code}
                onChange={(e) => setCode(e.target.value)}
              />
            </div>
            <div className="form-control mt-6">
              <button
                type="submit"
                id="totp-submit"
                className="btn btn-primary w-full"
                disabled={busy}
              >
                {t("Verify")}
              </button>
            </div>
          </form>

          <p className="mt-4 text-xs text-base-content/60">
            {t(
              "Lost your authenticator? Use a recovery code or ask an admin to reset two-factor authentication.",
            )}
          </p>
        </>
      )}

      {pending.data && !passkeyAvailable && !totpEnabled && (
        <div role="alert" id="second-factor-unavailable" className="alert alert-warning">
          <HeroIcon name="exclamation-triangle" className="w-5 h-5 shrink-0" />
          <span>
            {t(
              "Your passkey can't be used at this address. Sign in from the address where you added it, or ask an admin to reset two-factor authentication.",
            )}
          </span>
        </div>
      )}

      <div className="mt-2 text-center">
        <Link
          to="/auth/login"
          search={next ? { next } : {}}
          id="totp-back"
          className="link link-hover text-sm"
        >
          {t("Back to sign in")}
        </Link>
      </div>
    </AuthCard>
  );
}
