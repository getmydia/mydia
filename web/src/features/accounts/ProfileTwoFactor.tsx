import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useState } from "react";
import { api } from "../../api/client";
import { type User, meQuery } from "../../app/auth";
import { useT } from "../../i18n";
import type { Flash } from "./ProfilePasskeys";

class ApiFailure extends Error {
  constructor(message: string | undefined, cause: unknown) {
    super(message ?? "", { cause });
  }
}

function message(error: unknown): string | undefined {
  if (error && typeof error === "object" && "error" in error) {
    return (error as { error?: { message?: string } }).error?.message;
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

function CodesList({ codes }: { codes: string[] }) {
  const t = useT();
  return (
    <>
      <p className="mb-3 text-sm text-base-content/60">
        {t("Save these recovery codes somewhere safe. Each can be used once and they will not be shown again.")}
      </p>
      <ul className="mb-4 grid grid-cols-2 gap-2 rounded-box bg-base-200 p-3 font-mono text-sm">
        {codes.map((code) => (
          <li key={code}>
            <code>{code}</code>
          </li>
        ))}
      </ul>
    </>
  );
}

function SetupModal({
  hasPassword,
  onClose,
  onEnabled,
}: {
  hasPassword: boolean;
  onClose: () => void;
  onEnabled: (codes: string[]) => void;
}) {
  const t = useT();
  const [step, setStep] = useState<"password" | "secret" | "codes">("password");
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [secret, setSecret] = useState("");
  const [uri, setUri] = useState("");
  const [codes, setCodes] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);

  const start = useMutation({
    mutationFn: async () => {
      const { data, error } = await api.POST("/api/v1/accounts/me/2fa/setup", {
        body: { password },
      });
      if (error || !data) throw new ApiFailure(message(error), error);
      return data;
    },
    onSuccess: (data) => {
      setSecret(data.secret);
      setUri(data.otpauth_uri);
      setStep("secret");
      setError(null);
    },
    onError: (e: Error) => setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });

  const confirm = useMutation({
    mutationFn: async () => {
      const { data, error } = await api.POST("/api/v1/accounts/me/2fa/confirm", {
        body: { code: code.trim() },
      });
      if (error || !data) throw new ApiFailure(message(error), error);
      return data;
    },
    onSuccess: (data) => {
      setCodes(data.recovery_codes);
      setStep("codes");
      setError(null);
    },
    onError: (e: Error) => setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });

  const submitPassword = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    if (hasPassword && !password) setError(t("can't be blank"));
    else start.mutate();
  };

  const submitCode = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    if (!code.trim()) setError(t("can't be blank"));
    else confirm.mutate();
  };

  return (
    <Modal title={t("Set up two-factor authentication")} id="totp-setup-title" onClose={onClose}>
      {error && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{error}</span>
        </div>
      )}
      {step === "password" && (
        <form onSubmit={submitPassword} noValidate className="space-y-4">
          {hasPassword && (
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
          )}
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("Cancel")}
            </button>
            <button type="submit" className="btn btn-primary" disabled={start.isPending}>
              {t("Continue")}
            </button>
          </div>
        </form>
      )}
      {step === "secret" && (
        <form onSubmit={submitCode} noValidate className="space-y-4">
          <p>{t("Enter this secret in your authenticator app:")}</p>
          <p className="rounded-box bg-base-200 p-3 font-mono text-sm">
            <code id="totp-secret">{secret}</code>
          </p>
          {uri && (
            <a className="link text-sm" href={uri}>
              {t("Open in your authenticator app")}
            </a>
          )}
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Authentication code")}</span>
            <input
              inputMode="numeric"
              autoComplete="one-time-code"
              className="input input-bordered w-full"
              placeholder="123456"
              value={code}
              onChange={(e) => setCode(e.target.value)}
            />
          </label>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("Cancel")}
            </button>
            <button type="submit" className="btn btn-primary" disabled={confirm.isPending}>
              {t("Enable two-factor authentication")}
            </button>
          </div>
        </form>
      )}
      {step === "codes" && (
        <>
          <CodesList codes={codes} />
          <div className="modal-action">
            <button type="button" className="btn btn-primary" onClick={() => onEnabled(codes)}>
              {t("Done")}
            </button>
          </div>
        </>
      )}
    </Modal>
  );
}

function PasswordActionModal({
  title,
  id,
  submitLabel,
  path,
  onClose,
  onDone,
}: {
  title: string;
  id: string;
  submitLabel: string;
  path: "/api/v1/accounts/me/2fa/disable" | "/api/v1/accounts/me/recovery-codes";
  onClose: () => void;
  onDone: (codes: string[] | null) => void;
}) {
  const t = useT();
  const [password, setPassword] = useState("");
  const [error, setError] = useState<string | null>(null);
  const action = useMutation({
    mutationFn: async () => {
      if (path === "/api/v1/accounts/me/2fa/disable") {
        const { error } = await api.POST(path, { body: { password } });
        if (error) throw new ApiFailure(message(error), error);
        return null;
      }
      const { data, error } = await api.POST(path, { body: { password } });
      if (error || !data) throw new ApiFailure(message(error), error);
      return data.recovery_codes;
    },
    onSuccess: (codes) => onDone(codes),
    onError: (e: Error) => setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    if (!password) setError(t("can't be blank"));
    else action.mutate();
  };
  return (
    <Modal title={title} id={id} onClose={onClose}>
      {error && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{error}</span>
        </div>
      )}
      <form onSubmit={submit} noValidate className="space-y-4">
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
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={action.isPending}>
            {submitLabel}
          </button>
        </div>
      </form>
    </Modal>
  );
}

export function TwoFactorSection({
  user,
  hasPassword,
  onFlash,
}: {
  user: User;
  hasPassword: boolean;
  onFlash: (f: Flash) => void;
}) {
  const t = useT();
  const queryClient = useQueryClient();
  const [setupOpen, setSetupOpen] = useState(false);
  const [regenOpen, setRegenOpen] = useState(false);
  const [disableOpen, setDisableOpen] = useState(false);
  const [shownCodes, setShownCodes] = useState<string[] | null>(null);

  const setHasTotp = (enabled: boolean) => {
    queryClient.setQueryData<User | null>(meQuery.queryKey, (current) =>
      current ? { ...current, has_totp: enabled } : current,
    );
  };

  return (
    <section id="two-factor-section" aria-labelledby="two-factor-title" className="mt-6 border-t border-base-300 pt-4">
      <div className="flex items-center gap-2">
        <h3 id="two-factor-title" className="font-medium">
          {t("Two-factor authentication")}
        </h3>
        {user.has_totp && <span className="badge badge-primary badge-sm">{t("Enabled")}</span>}
      </div>
      {user.has_totp ? (
        <>
          <p className="mb-3 mt-1 text-sm text-base-content/60">
            {t("Use an authenticator app code or a recovery code when signing in.")}
          </p>
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              className="btn btn-outline btn-sm"
              onClick={() => setRegenOpen(true)}
            >
              {t("Regenerate recovery codes")}
            </button>
            <button
              type="button"
              className="btn btn-outline btn-sm text-error"
              onClick={() => setDisableOpen(true)}
            >
              {t("Disable two-factor authentication")}
            </button>
          </div>
        </>
      ) : (
        <>
          <p className="mb-3 mt-1 text-sm text-base-content/60">
            {t("Require a code from an authenticator app in addition to your password.")}
          </p>
          <button
            type="button"
            className="btn btn-outline btn-sm"
            onClick={() => setSetupOpen(true)}
          >
            {t("Set up two-factor authentication")}
          </button>
        </>
      )}

      {setupOpen && (
        <SetupModal
          hasPassword={hasPassword}
          onClose={() => setSetupOpen(false)}
          onEnabled={(codes) => {
            setSetupOpen(false);
            setHasTotp(true);
            setShownCodes(codes);
            onFlash({ kind: "info", text: t("Two-factor authentication enabled") });
          }}
        />
      )}
      {regenOpen && (
        <PasswordActionModal
          title={t("Regenerate recovery codes")}
          id="recovery-regenerate-title"
          submitLabel={t("Regenerate recovery codes")}
          path="/api/v1/accounts/me/recovery-codes"
          onClose={() => setRegenOpen(false)}
          onDone={(codes) => {
            setRegenOpen(false);
            if (codes) {
              setShownCodes(codes);
              onFlash({ kind: "info", text: t("Recovery codes regenerated") });
            }
          }}
        />
      )}
      {disableOpen && (
        <PasswordActionModal
          title={t("Disable two-factor authentication")}
          id="totp-disable-title"
          submitLabel={t("Disable two-factor authentication")}
          path="/api/v1/accounts/me/2fa/disable"
          onClose={() => setDisableOpen(false)}
          onDone={() => {
            setDisableOpen(false);
            setHasTotp(false);
            onFlash({ kind: "info", text: t("Two-factor authentication disabled") });
          }}
        />
      )}
      {shownCodes && (
        <Modal title={t("Recovery codes")} id="recovery-codes-title" onClose={() => setShownCodes(null)}>
          <CodesList codes={shownCodes} />
          <div className="modal-action">
            <button type="button" className="btn btn-primary" onClick={() => setShownCodes(null)}>
              {t("Done")}
            </button>
          </div>
        </Modal>
      )}
    </section>
  );
}
