import { useQueryClient } from "@tanstack/react-query";
import { getRouteApi, useRouter } from "@tanstack/react-router";
import { type FormEvent, useState } from "react";
import { api } from "../../api/client";
import { safeNext, signedIn, useBootstrap } from "../../app/auth";
import { useT } from "../../i18n";
import { AuthCard } from "./AuthCard";
import { authErrorMessage, errorCode } from "./messages";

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

  const shown = error ?? authErrorMessage(t, errorParam);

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
      <p className="mb-4 text-sm text-base-content/70">{t("Sign in with your username and password.")}</p>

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

      {bootstrap.data?.oidc_enabled && (
        <>
          {localEnabled && <div className="divider">{t.pt("divider between login options", "OR")}</div>}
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
