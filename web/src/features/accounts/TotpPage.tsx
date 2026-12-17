import { useQueryClient } from "@tanstack/react-query";
import { Link, getRouteApi, useRouter } from "@tanstack/react-router";
import { type FormEvent, useState } from "react";
import { api } from "../../api/client";
import { safeNext, signedIn } from "../../app/auth";
import { useT } from "../../i18n";
import { AuthCard } from "./AuthCard";
import { authErrorMessage, errorCode } from "./messages";

const route = getRouteApi("/auth/login/totp");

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
  const shown = error ?? authErrorMessage(t, errorParam);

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

      <p className="mb-4 text-sm text-base-content/70">
        {t("Enter the 6-digit code from your authenticator app, or one of your recovery codes.")}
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
            autoFocus
            value={code}
            onChange={(e) => setCode(e.target.value)}
          />
        </div>
        <div className="form-control mt-6">
          <button type="submit" id="totp-submit" className="btn btn-primary w-full" disabled={busy}>
            {t("Verify")}
          </button>
        </div>
      </form>

      <p className="mt-4 text-xs text-base-content/60">
        {t("Lost your authenticator? Use a recovery code or ask an admin to reset two-factor authentication.")}
      </p>

      <div className="mt-2 text-center">
        <Link to="/auth/login" search={next ? { next } : {}} id="totp-back" className="link link-hover text-sm">
          {t("Back to sign in")}
        </Link>
      </div>
    </AuthCard>
  );
}
