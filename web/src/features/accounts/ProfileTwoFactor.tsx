import { queryOptions, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import QRCode from "qrcode";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { meQuery, type User } from "../../app/auth";
import { useTimeDisplay } from "../../app/timeDisplay";
import type { Flash } from "../../components/Flash";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { formatDate } from "./adminUi";
import { Field, HeroIcon } from "./kit";

/** A refused request: the server's sentence, an Elixir msgid. */
class ApiFailure extends Error {
  readonly status: number;
  constructor(status: number, body: unknown) {
    super((body as { error?: { message?: string } } | undefined)?.error?.message ?? "", {
      cause: body,
    });
    this.status = status;
  }
}

const statusQuery = queryOptions({
  queryKey: ["profile", "two-factor"],
  queryFn: async () => {
    const { data, error, response } = await api.GET("/api/v1/accounts/me/2fa");
    if (error || !data) {
      throw new ApiFailure(response.status, error);
    }
    return data;
  },
});

type Setup = components["schemas"]["TotpSetupResponse"];
type Step =
  | { name: "enrolling"; setup: Setup }
  | { name: "regenerating" }
  | { name: "disabling" }
  | { name: "show_codes"; codes: string[] };

function QrCode({ uri }: { uri: string }) {
  const [svg, setSvg] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    QRCode.toString(uri, { type: "svg", width: 200, margin: 0 }).then(
      (s) => live && setSvg(s),
      () => live && setSvg(null),
    );
    return () => {
      live = false;
    };
  }, [uri]);
  return (
    <div
      id="totp-qr"
      className="flex justify-center bg-white rounded-box p-3 mb-3 [&>svg]:size-[200px]"
      // biome-ignore lint/security/noDangerouslySetInnerHtml: the SVG is generated locally by the qrcode library from the provisioning URI, not taken from user or server HTML
      dangerouslySetInnerHTML={{ __html: svg ?? "" }}
    />
  );
}

/** `ProfileLive.TwoFactorComponent`. */
export function TwoFactorSection({ user, onFlash }: { user: User; onFlash: (f: Flash) => void }) {
  const t = useT();
  const display = useTimeDisplay();
  const queryClient = useQueryClient();
  const [step, setStep] = useState<Step | null>(null);
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const status = useQuery({ ...statusQuery, enabled: user.has_totp });

  const go = (next: Step | null) => {
    setStep(next);
    setPassword("");
    setCode("");
    setError(null);
  };
  const setHasTotp = (enabled: boolean) => {
    queryClient.setQueryData<User | null>(meQuery.queryKey, (current) =>
      current ? { ...current, has_totp: enabled } : current,
    );
    void queryClient.invalidateQueries({ queryKey: statusQuery.queryKey });
  };
  const failed = (e: Error) =>
    setError(e instanceof ApiFailure && e.message ? serverText(e.message) : t("An error occurred"));

  const start = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/accounts/me/2fa/setup");
      if (error || !data) {
        throw new ApiFailure(response.status, error);
      }
      return data;
    },
    onSuccess: (setup) => go({ name: "enrolling", setup }),
    onError: () => onFlash({ kind: "error", text: t("An error occurred") }),
  });
  const confirm = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/accounts/me/2fa/confirm", {
        body: { code: code.trim() },
      });
      if (error || !data) {
        throw new ApiFailure(response.status, error);
      }
      return data.recovery_codes;
    },
    onSuccess: (codes) => {
      go({ name: "show_codes", codes });
      setHasTotp(true);
    },
    onError: (e: Error) => {
      if (e instanceof ApiFailure && e.status === 409) {
        go(null);
        setHasTotp(true);
        onFlash({ kind: "error", text: t("Two-factor authentication is already on.") });
      } else if (e.message === "Invalid code") {
        setCode("");
        setError(
          t("That code didn't match. Check that your device's clock is correct and try again."),
        );
      } else {
        failed(e);
      }
    },
  });
  const regenerate = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/accounts/me/recovery-codes", {
        body: { code: code.trim() },
      });
      if (error || !data) {
        throw new ApiFailure(response.status, error);
      }
      return data.recovery_codes;
    },
    onSuccess: (codes) => {
      go({ name: "show_codes", codes });
      void queryClient.invalidateQueries({ queryKey: statusQuery.queryKey });
    },
    onError: failed,
  });
  const disable = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.POST("/api/v1/accounts/me/2fa/disable", {
        body: { password, code: code.trim() },
      });
      if (error) {
        throw new ApiFailure(response.status, error);
      }
    },
    onSuccess: () => {
      go(null);
      setHasTotp(false);
      onFlash({ kind: "info", text: t("Two-factor authentication turned off.") });
    },
    onError: failed,
  });
  const pending = confirm.isPending || regenerate.isPending || disable.isPending;

  const form = (submit: () => void, fields: ReactNode, label: string, danger = false) => (
    <form
      onSubmit={(e: FormEvent) => {
        e.preventDefault();
        setError(null);
        submit();
      }}
    >
      {fields}
      <div className="modal-action">
        <button type="button" className="btn btn-ghost" onClick={() => go(null)}>
          {t("Cancel")}
        </button>
        <button
          type="submit"
          className={danger ? "btn btn-error" : "btn btn-primary"}
          disabled={pending}
        >
          {label}
        </button>
      </div>
    </form>
  );
  const codeField = (label: string, numeric = false) => (
    <Field
      type="text"
      label={label}
      autoComplete="one-time-code"
      inputMode={numeric ? "numeric" : undefined}
      required
      value={code}
      onChange={(e) => setCode(e.target.value)}
    />
  );

  return (
    <div id="two-factor-card" className="mt-6 border-t border-base-300 pt-6">
      <h3 className="font-semibold flex items-center gap-2 mb-2">
        <HeroIcon name="device-phone-mobile" className="w-5 h-5" /> {t("Two-factor authentication")}
      </h3>
      {user.has_totp ? (
        <>
          <div id="totp-status" className="flex flex-wrap items-center gap-3 mb-4">
            <span className="badge badge-success">{t("On")}</span>
            {status.data?.enabled_at && (
              <span className="text-sm text-base-content/70">
                {t("Enabled %{date}", { date: formatDate(status.data.enabled_at, display) ?? "" })}
                {" · "}
                {t.nt(
                  "%{count} recovery code left",
                  "%{count} recovery codes left",
                  status.data.recovery_codes_remaining,
                  { count: status.data.recovery_codes_remaining },
                )}
              </span>
            )}
          </div>
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              id="totp-regenerate-btn"
              className="btn btn-outline btn-sm"
              onClick={() => go({ name: "regenerating" })}
            >
              <HeroIcon name="arrow-path" className="w-4 h-4" /> {t("New recovery codes")}
            </button>
            <button
              type="button"
              id="totp-disable-btn"
              className="btn btn-ghost btn-sm text-error"
              onClick={() => go({ name: "disabling" })}
            >
              {t("Turn off")}
            </button>
          </div>
        </>
      ) : (
        <>
          <p className="text-base-content/70 mb-4">
            {t(
              "Ask for a code from an authenticator app each time you sign in with your password.",
            )}
          </p>
          <button
            type="button"
            id="totp-enable-btn"
            className="btn btn-outline"
            disabled={start.isPending}
            onClick={() => start.mutate()}
          >
            <HeroIcon name="shield-check" className="w-4 h-4" />{" "}
            {t("Set up two-factor authentication")}
          </button>
        </>
      )}

      {step && (
        <div
          className="modal modal-open"
          id="totp-enroll-modal"
          role="dialog"
          aria-modal="true"
          aria-labelledby="totp-modal-title"
        >
          <div className="modal-box">
            {step.name !== "show_codes" && (
              <button
                type="button"
                className="btn btn-sm btn-circle btn-ghost absolute right-2 top-2"
                aria-label={t("Close")}
                onClick={() => go(null)}
              >
                <HeroIcon name="x-mark" className="w-4 h-4" />
              </button>
            )}
            {error && (
              <div role="alert" className="alert alert-error mb-4" id="totp-modal-error">
                <HeroIcon name="exclamation-circle" className="w-5 h-5" />
                <span>{error}</span>
              </div>
            )}
            {step.name === "enrolling" && (
              <>
                <h3 id="totp-modal-title" className="font-bold text-lg mb-2">
                  {t("Scan with your authenticator")}
                </h3>
                <p className="text-sm text-base-content/70 mb-4">
                  {t(
                    "Scan the code with an app such as Aegis, 2FAS or 1Password, or enter the key by hand.",
                  )}
                </p>
                <QrCode uri={step.setup.otpauth_uri} />
                <code
                  id="totp-secret"
                  className="block font-mono text-sm break-all bg-base-200 rounded p-2 mb-4 select-all"
                >
                  {step.setup.secret}
                </code>
                {form(() => confirm.mutate(), codeField(t("6-digit code"), true), t("Turn on"))}
              </>
            )}
            {step.name === "regenerating" && (
              <>
                <h3 id="totp-modal-title" className="font-bold text-lg mb-4">
                  {t("New recovery codes")}
                </h3>
                <p className="text-sm text-base-content/70 mb-4">
                  {t("Your current recovery codes will stop working.")}
                </p>
                {form(
                  () => regenerate.mutate(),
                  codeField(t("Authentication code")),
                  t("Generate"),
                )}
              </>
            )}
            {step.name === "disabling" && (
              <>
                <h3 id="totp-modal-title" className="font-bold text-lg mb-4">
                  {t("Turn off two-factor authentication")}
                </h3>
                {form(
                  () => disable.mutate(),
                  <>
                    <Field
                      type="password"
                      label={t("Current password")}
                      autoComplete="current-password"
                      required
                      value={password}
                      onChange={(e) => setPassword(e.target.value)}
                    />
                    {codeField(t("Authentication code or recovery code"))}
                  </>,
                  t("Turn off"),
                  true,
                )}
              </>
            )}
            {step.name === "show_codes" && (
              <>
                <h3 id="totp-modal-title" className="font-bold text-lg mb-2">
                  {t("Save your recovery codes")}
                </h3>
                <p className="text-sm text-base-content/70 mb-4">
                  {t(
                    "Each code signs you in once if you lose your authenticator. They won't be shown again.",
                  )}
                </p>
                <ul
                  id="recovery-codes"
                  className="grid grid-cols-2 gap-2 font-mono text-sm bg-base-200 rounded-box p-4 mb-4"
                >
                  {step.codes.map((c) => (
                    <li key={c}>{c}</li>
                  ))}
                </ul>
                <div className="modal-action">
                  <a
                    id="recovery-codes-download"
                    className="btn btn-outline"
                    href={`data:text/plain;charset=utf-8,${encodeURIComponent(`${step.codes.join("\n")}\n`)}`}
                    download="mydia-recovery-codes.txt"
                  >
                    <HeroIcon name="arrow-down-tray" className="w-4 h-4" /> {t("Download")}
                  </a>
                  <button
                    type="button"
                    id="totp-done-btn"
                    className="btn btn-primary"
                    onClick={() => go(null)}
                  >
                    {t("I saved these")}
                  </button>
                </div>
              </>
            )}
          </div>
          {step.name !== "show_codes" && (
            // biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity)
            // biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity)
            <div className="modal-backdrop bg-black/50" onClick={() => go(null)} />
          )}
        </div>
      )}
    </div>
  );
}
