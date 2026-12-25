import { useQueryClient } from "@tanstack/react-query";
import { useRouter } from "@tanstack/react-router";
import { type FormEvent, useState } from "react";
import { api } from "../../api/client";
import { signedIn, useBootstrap } from "../../app/auth";
import { copyText } from "../../app/clipboard";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { AuthCard } from "./AuthCard";
import { Field, HeroIcon } from "./kit";
import { authErrorMessage, errorCode, errorMessage } from "./messages";

type Mode = "custom" | "random";

/** First-time setup (`FirstTimeSetupLive`): creates the first admin and signs in. */
export function SetupPage() {
  const t = useT();
  const router = useRouter();
  const queryClient = useQueryClient();
  const bootstrap = useBootstrap();
  const [username, setUsername] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [mode, setMode] = useState<Mode>("custom");
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [generated, setGenerated] = useState<string | null>(null);
  const [copy, setCopy] = useState<"copied" | "failed" | null>(null);

  async function submit(e: FormEvent) {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const { data, error } = await api.POST("/api/v1/accounts/setup", {
        body: {
          username,
          display_name: displayName.trim() || null,
          password_mode: mode,
          ...(mode === "custom" ? { password } : {}),
        },
      });
      if (!data) {
        const code = errorCode(error);
        setError(
          code === "local_auth_disabled"
            ? authErrorMessage(t, code)
            : serverText(errorMessage(error) ?? "") || authErrorMessage(t, "internal"),
        );
        return;
      }
      signedIn(queryClient, data.user);
      if (data.generated_password) {
        setGenerated(data.generated_password);
      } else {
        await router.navigate({ to: "/" });
      }
    } catch {
      setError(authErrorMessage(t, "internal"));
    } finally {
      setBusy(false);
    }
  }

  if (generated) {
    return (
      <AuthCard wide title={t("Welcome to Mydia")}>
        <h2 className="card-title text-2xl font-bold">{t("Your Admin Password")}</h2>
        <div className="alert alert-warning my-4">
          <div>
            <h3 className="font-bold">{t("Save this password now!")}</h3>
            <div className="text-sm">
              {t("This password will only be shown once and cannot be recovered.")}
            </div>
          </div>
        </div>
        <div className="form-control">
          <label className="label" htmlFor="generated-password">
            <span className="label-text font-medium">{t("Your Admin Password")}</span>
          </label>
          <div className="flex gap-2">
            <input
              type="text"
              id="generated-password"
              className="input input-bordered w-full font-mono"
              readOnly
              value={generated}
              onFocus={(e) => e.target.select()}
            />
            <button
              type="button"
              className="btn btn-square btn-outline"
              title={t("Copy password")}
              aria-label={t("Copy password")}
              onClick={async () => setCopy((await copyText(generated)) ? "copied" : "failed")}
            >
              <HeroIcon name={copy === "copied" ? "check" : "clipboard"} className="w-5 h-5" />
            </button>
          </div>
          <span className="label-text-alt" aria-live="polite">
            {copy === "copied"
              ? t("Copied")
              : copy === "failed"
                ? t("Could not copy. Select the password and copy it yourself.")
                : null}
          </span>
        </div>
        <div className="card-actions mt-6 justify-end">
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => {
              setGenerated(null);
              void router.navigate({ to: "/" });
            }}
          >
            {t("Continue to Mydia")}
          </button>
        </div>
      </AuthCard>
    );
  }

  const localEnabled = bootstrap.data?.local_enabled ?? true;
  const oidcEnabled = bootstrap.data?.oidc_enabled ?? false;
  return (
    <AuthCard wide title={t("Welcome to Mydia")}>
      <h2 className="card-title text-2xl font-bold">{t("Welcome to Mydia!")}</h2>
      <p className="mb-4 text-sm text-base-content/70">
        {localEnabled && oidcEnabled
          ? t("Choose how you'd like to set up your admin account:")
          : t("Let's create your admin account to get started.")}
      </p>

      {error && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{error}</span>
        </div>
      )}

      {oidcEnabled && (
        <>
          <div className="alert alert-info mb-4">
            <div>
              <div className="font-semibold">{t("OIDC Authentication Available")}</div>
              <div className="text-sm">
                {t("You can log in with OIDC - the first user will automatically become an admin.")}
              </div>
            </div>
          </div>
          <a href="/auth/oidc" className="btn btn-primary btn-outline mb-4 w-full">
            {t("Log in with OIDC")}
          </a>
          {localEnabled && (
            <>
              <div className="divider">{t.pt("divider between login options", "OR")}</div>
              <p className="mb-4 text-sm text-base-content/70">
                {t("Create a local admin account:")}
              </p>
            </>
          )}
        </>
      )}

      {localEnabled && (
        <form id="setup-form" onSubmit={submit}>
          <div className="form-control">
            <label className="label" htmlFor="user_username">
              <span className="label-text">{t("Username")}</span>
            </label>
            <Field
              id="user_username"
              name="user[username]"
              type="text"
              required
              autoFocus
              value={username}
              onChange={(e) => setUsername(e.target.value)}
            />
          </div>
          <div className="form-control mt-4">
            <label className="label" htmlFor="user_display_name">
              <span className="label-text">{t("Display Name (Optional)")}</span>
            </label>
            <Field
              id="user_display_name"
              name="user[display_name]"
              type="text"
              value={displayName}
              onChange={(e) => setDisplayName(e.target.value)}
            />
          </div>

          <div className="divider">{t("Password Setup")}</div>

          <div className="form-control" role="radiogroup" aria-labelledby="password-mode-label">
            {/** biome-ignore lint/a11y/noLabelWithoutControl: mirrors Elixir markup (UI parity) */}
            <label id="password-mode-label" className="label cursor-pointer">
              <span className="label-text">{t("Choose how to set your password")}</span>
            </label>
            <div className="flex flex-wrap gap-x-4 gap-y-2">
              {(
                [
                  ["custom", t("Set my own password")],
                  ["random", t("Generate random password")],
                ] as const
              ).map(([value, label]) => (
                <label key={value} className="label cursor-pointer gap-2">
                  <input
                    type="radio"
                    name="password_mode"
                    value={value}
                    className="radio radio-primary"
                    checked={mode === value}
                    onChange={() => setMode(value)}
                  />
                  <span className="label-text">{label}</span>
                </label>
              ))}
            </div>
          </div>

          {mode === "custom" ? (
            <div className="form-control mt-4">
              <label className="label" htmlFor="user_password">
                <span className="label-text">{t("Password")}</span>
              </label>
              <Field
                id="user_password"
                name="user[password]"
                type="password"
                autoComplete="new-password"
                required
                minLength={8}
                value={password}
                onChange={(e) => setPassword(e.target.value)}
              />
            </div>
          ) : (
            <div className="alert alert-info mt-4">
              <span>
                {t("A secure random password will be generated and displayed after creation.")}
              </span>
            </div>
          )}

          <div className="card-actions mt-6 justify-end">
            <button type="submit" className="btn btn-primary" disabled={busy}>
              {t("Create Admin Account")}
            </button>
          </div>
        </form>
      )}

      {!localEnabled && !oidcEnabled && (
        <div className="alert alert-error">
          <span>
            {t(
              "No authentication methods are configured. Please enable LOCAL_AUTH_ENABLED or configure OIDC.",
            )}
          </span>
        </div>
      )}
    </AuthCard>
  );
}
