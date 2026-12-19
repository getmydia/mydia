import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import { api } from "../../api/client";
import { meQuery, type User } from "../../app/auth";
import { useT } from "../../i18n";
import { HeroIcon } from "./kit";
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

function CodesList({ codes }: { codes: string[] }) {
  const t = useT();
  return (
    <>
      <p className="mb-3 text-sm text-base-content/60">
        {t(
          "Save these recovery codes somewhere safe. Each can be used once and they will not be shown again.",
        )}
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
  onClose,
  onEnabled,
}: {
  onClose: () => void;
  onEnabled: (codes: string[]) => void;
}) {
  const t = useT();
  const [step, setStep] = useState<"secret" | "codes">("secret");
  const [code, setCode] = useState("");
  const [secret, setSecret] = useState("");
  const [uri, setUri] = useState("");
  const [codes, setCodes] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);

  const start = useMutation({
    mutationFn: async () => {
      const { data, error } = await api.POST("/api/v1/accounts/me/2fa/setup");
      if (error || !data) {
        throw new ApiFailure(message(error), error);
      }
      return data;
    },
    onSuccess: (data) => {
      setSecret(data.secret);
      setUri(data.otpauth_uri);
      setError(null);
    },
    onError: (e: Error) =>
      setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });

  // biome-ignore lint/correctness/useExhaustiveDependencies: the enrolment secret is generated once when the modal opens, as Elixir's start_enroll/2
  useEffect(() => {
    start.mutate();
    // The enrolment secret is generated once when the modal opens, as
    // Elixir's TwoFactorComponent.start_enroll/2 does.
  }, []);

  const confirm = useMutation({
    mutationFn: async () => {
      const { data, error } = await api.POST("/api/v1/accounts/me/2fa/confirm", {
        body: { code: code.trim() },
      });
      if (error || !data) {
        throw new ApiFailure(message(error), error);
      }
      return data;
    },
    onSuccess: (data) => {
      setCodes(data.recovery_codes);
      setStep("codes");
      setError(null);
    },
    onError: (e: Error) =>
      setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });

  const submitCode = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    if (!code.trim()) {
      setError(t("can't be blank"));
    } else {
      confirm.mutate();
    }
  };

  return (
    <Modal title={t("Set up two-factor authentication")} id="totp-setup-title" onClose={onClose}>
      {error && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{error}</span>
        </div>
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
            <button
              type="submit"
              className="btn btn-primary"
              disabled={confirm.isPending || !secret}
            >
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

function SecondFactorActionModal({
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
  const isDisable = path === "/api/v1/accounts/me/2fa/disable";
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [error, setError] = useState<string | null>(null);
  const action = useMutation({
    mutationFn: async () => {
      if (isDisable) {
        const { error } = await api.POST(path, { body: { password, code: code.trim() } });
        if (error) {
          throw new ApiFailure(message(error), error);
        }
        return null;
      }
      const { data, error } = await api.POST(path, { body: { code: code.trim() } });
      if (error || !data) {
        throw new ApiFailure(message(error), error);
      }
      return data.recovery_codes;
    },
    onSuccess: (codes) => onDone(codes),
    onError: (e: Error) =>
      setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    if (isDisable && !password) {
      setError(t("can't be blank"));
    } else if (!code.trim()) {
      setError(t("can't be blank"));
    } else {
      action.mutate();
    }
  };
  return (
    <Modal title={title} id={id} onClose={onClose}>
      {error && (
        <div role="alert" className="alert alert-error mb-4">
          <span>{error}</span>
        </div>
      )}
      <form onSubmit={submit} noValidate className="space-y-4">
        {isDisable && (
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
        <label className="form-control w-full">
          <span className="label-text mb-1 block">
            {isDisable ? t("Authentication code or recovery code") : t("Authentication code")}
          </span>
          <input
            type="text"
            required
            autoComplete="one-time-code"
            className="input input-bordered w-full font-mono"
            value={code}
            onChange={(e) => setCode(e.target.value)}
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

export function TwoFactorSection({ user, onFlash }: { user: User; onFlash: (f: Flash) => void }) {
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
    <div id="two-factor-card" className="mt-6 border-t border-base-300 pt-6">
      <h3 className="font-semibold flex items-center gap-2 mb-2">
        <HeroIcon name="device-phone-mobile" className="w-5 h-5" /> {t("Two-factor authentication")}
      </h3>
      {user.has_totp ? (
        <>
          <div id="totp-status" className="flex flex-wrap items-center gap-3 mb-4">
            <span className="badge badge-success">{t("On")}</span>
          </div>
          <div className="flex flex-wrap gap-2">
            <button
              type="button"
              id="totp-regenerate-btn"
              className="btn btn-outline btn-sm"
              onClick={() => setRegenOpen(true)}
            >
              <HeroIcon name="arrow-path" className="w-4 h-4" /> {t("New recovery codes")}
            </button>
            <button
              type="button"
              id="totp-disable-btn"
              className="btn btn-ghost btn-sm text-error"
              onClick={() => setDisableOpen(true)}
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
            onClick={() => setSetupOpen(true)}
          >
            <HeroIcon name="shield-check" className="w-4 h-4" />{" "}
            {t("Set up two-factor authentication")}
          </button>
        </>
      )}

      {setupOpen && (
        <SetupModal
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
        <SecondFactorActionModal
          title={t("New recovery codes")}
          id="recovery-regenerate-title"
          submitLabel={t("Generate")}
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
        <SecondFactorActionModal
          title={t("Turn off two-factor authentication")}
          id="totp-disable-title"
          submitLabel={t("Turn off")}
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
        <Modal
          title={t("Recovery codes")}
          id="recovery-codes-title"
          onClose={() => setShownCodes(null)}
        >
          <CodesList codes={shownCodes} />
          <div className="modal-action">
            <button type="button" className="btn btn-primary" onClick={() => setShownCodes(null)}>
              {t("Done")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}
