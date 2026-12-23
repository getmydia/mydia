import { type FormEvent, useRef, useState } from "react";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { errorText, Modal } from "../accounts/adminUi";
import {
  answerDefinitionLogin,
  beginDefinitionLogin,
  type IndexerCardigannDefinition,
  type IndexerLoginChallenge,
  type IndexerLoginResult,
} from "./api";
import { HeroIcon } from "./heroicon";

interface Login {
  definition: IndexerCardigannDefinition;
  challenge: IndexerLoginChallenge | null;
  error: string | null;
  busy: boolean;
}

/**
 * `AdminIndexersLive.LoginFlow`: logging in to a library indexer whose tracker
 * asks a person for a captcha or a one-time code. Nothing opens until the
 * tracker asks: a login that needs no answers, or fails first, only flashes.
 */
export function useDefinitionLogin({
  onFlash,
  onLoggedIn,
}: {
  onFlash: (flash: { kind: "info" | "error"; text: string }) => void;
  onLoggedIn: () => void;
}) {
  const t = useT();
  const [login, setLogin] = useState<Login | null>(null);
  // Closing the dialog abandons the request in flight.
  const attempt = useRef(0);

  const run = async (current: Login, request: () => Promise<IndexerLoginResult>) => {
    attempt.current += 1;
    const mine = attempt.current;
    setLogin({ ...current, busy: true });
    let result: IndexerLoginResult;
    try {
      result = await request();
    } catch (error) {
      result = {
        status: "failed",
        error: errorText(error, t("The login request failed. Try again.")),
      };
    }
    if (result.status === "logged_in") {
      onLoggedIn();
    }
    return mine === attempt.current ? result : null;
  };

  const begin = async (current: Login) => {
    const result = await run(current, () => beginDefinitionLogin(current.definition.id));
    if (result?.status === "logged_in") {
      succeed(current);
    } else if (result?.status === "needs_input" && result.challenge) {
      setLogin({ ...current, challenge: result.challenge, busy: false });
    } else if (result) {
      const error = result.error
        ? serverText(result.error)
        : t("The login request failed. Try again.");
      if (current.challenge) {
        setLogin({ ...current, error, busy: false });
      } else {
        setLogin(null);
        onFlash({ kind: "error", text: error });
      }
    }
  };

  const succeed = ({ definition }: Login) => {
    setLogin(null);
    onFlash({ kind: "info", text: t("Logged in to %{name}", { name: definition.name }) });
  };

  const answer = async (
    current: Login,
    challenge: IndexerLoginChallenge,
    answers: Record<string, string>,
  ) => {
    const result = await run(current, () =>
      answerDefinitionLogin(current.definition.id, challenge.id, answers),
    );
    if (result?.status === "logged_in") {
      succeed(current);
    } else if (result) {
      // A rejected answer: a fresh attempt gives a new image and keeps the dialog open.
      await begin({ ...current, error: result.error ? serverText(result.error) : null });
    }
  };

  const challenge = login?.challenge;
  return {
    busyId: login?.busy ? login.definition.id : undefined,
    begin: (definition: IndexerCardigannDefinition) =>
      void begin({ definition, challenge: null, error: null, busy: true }),
    dialog: login && challenge && (
      <LoginDialog
        name={login.definition.name}
        challenge={challenge}
        error={login.error}
        busy={login.busy}
        onRefresh={() => void begin({ ...login, error: null })}
        onSubmit={(answers) => void answer(login, challenge, answers)}
        onClose={() => {
          attempt.current += 1;
          setLogin(null);
        }}
      />
    ),
  };
}

/** `LoginComponents.login_modal/1`. */
function LoginDialog({
  name,
  challenge,
  error,
  busy,
  onRefresh,
  onSubmit,
  onClose,
}: {
  name: string;
  challenge: IndexerLoginChallenge;
  error: string | null;
  busy: boolean;
  onRefresh: () => void;
  onSubmit: (answers: Record<string, string>) => void;
  onClose: () => void;
}) {
  const t = useT();
  const submit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = new FormData(event.currentTarget);
    onSubmit(Object.fromEntries(challenge.fields.map((key) => [key, String(form.get(key) ?? "")])));
  };
  return (
    <Modal id="indexer-login-modal" title={t("Log in to %{name}", { name })} onClose={onClose}>
      {error && (
        <div role="alert" className="alert alert-error mb-3 text-sm">
          {error}
        </div>
      )}
      {/* A new attempt starts with empty answers. */}
      <form key={challenge.id} id="indexer-login-form" className="space-y-4" onSubmit={submit}>
        {challenge.fields.includes("captcha") && (
          <div className="space-y-2">
            {challenge.image && (
              <img
                id="indexer-login-captcha"
                src={challenge.image}
                alt={t("Captcha")}
                className="rounded border border-base-300 bg-white"
              />
            )}
            <button
              id="indexer-login-refresh"
              type="button"
              className="btn btn-ghost btn-xs"
              disabled={busy}
              onClick={onRefresh}
            >
              <HeroIcon name="hero-arrow-path" className="w-3 h-3" /> {t("New image")}
            </button>
            <label className="block">
              <span className="label mb-1">{t("Text in the image")}</span>
              <input
                id="indexer-login-field-captcha"
                name="captcha"
                type="text"
                className="input w-full"
                autoComplete="off"
              />
            </label>
          </div>
        )}
        {challenge.fields.includes("2facode") && (
          <label className="block">
            <span className="label mb-1">{t("Two-factor code")}</span>
            <input
              id="indexer-login-field-2facode"
              name="2facode"
              type="text"
              className="input w-full"
              inputMode="numeric"
              autoComplete="one-time-code"
            />
          </label>
        )}
        <div className="modal-action">
          <button
            id="indexer-login-cancel"
            type="button"
            className="btn btn-ghost"
            onClick={onClose}
          >
            {t("Cancel")}
          </button>
          <button
            id="indexer-login-submit"
            type="submit"
            className="btn btn-primary"
            disabled={busy}
          >
            {busy && <span className="loading loading-spinner loading-sm" />} {t("Log in")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
