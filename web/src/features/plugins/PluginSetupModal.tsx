import { useMutation, useQuery } from "@tanstack/react-query";
import { type FormEvent, useEffect, useRef, useState } from "react";
import { useT } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";
import { ApiFailure } from "../accounts/adminUi";
import { listUsers, mediaServersKeys } from "../media_servers/api";
import { Hero } from "../small_admin/Hero";
import { FormInput, FormSelect, FormTextarea } from "../small_admin/kit";
import {
  advanceSetup,
  cancelSetup,
  type PluginSetupField,
  type PluginSetupScreen,
  type PluginSetupSession,
  type PluginSetupStep,
  pluginErrorCode,
  pollSetup,
  startSetup,
} from "./api";

type Screen<K extends PluginSetupScreen["kind"]> = Extract<PluginSetupScreen, { kind: K }>;
type Advance = (input: Record<string, unknown>) => void;

/**
 * A plugin's setup screens in a modal (Elixir's `PluginSetupLive.Modal`): one
 * server-side walk, whose guest steps can take a while. Cancelling undoes the
 * walk, so a new instance never outlives a cancelled setup.
 */
export function PluginSetupModal({
  slug,
  instanceId,
  step,
  onClose,
}: {
  slug: string;
  /** Null sets up a new instance. */
  instanceId: string | null;
  step: PluginSetupStep;
  onClose: (status: "done" | "cancelled") => void;
}) {
  const t = useT();
  const id = "plugin-setup-modal";
  const [session, setSession] = useState<PluginSetupSession | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  /** The server refused the last call, so asking again would not help. */
  const [refused, setRefused] = useState(false);
  /** Counts the screens shown: the same screen again with an error keeps what was typed. */
  const [shown, setShown] = useState(0);
  const cancelling = useRef(false);
  const started = useRef(false);

  const cancel = useMutation({ mutationFn: cancelSetup });
  const finishCancel = (current: PluginSetupSession | null) => {
    if (current) {
      cancel.mutate(current, { onSettled: () => onClose("cancelled") });
    } else {
      onClose("cancelled");
    }
  };

  const call = useMutation({
    mutationFn: (request: () => Promise<PluginSetupSession>) => request(),
    onSuccess: (next) => {
      if (cancelling.current) {
        finishCancel(next);
        return;
      }
      setSession(next);
      setError(next.error ? serverText(next.error) : null);
      setRefused(false);
      if (!next.error) {
        setShown((n) => n + 1);
      }
      setLoading(false);
    },
    onError: (err) => {
      if (cancelling.current) {
        finishCancel(session);
        return;
      }
      setRefused(err instanceof ApiFailure);
      setError(
        !session && instanceId && pluginErrorCode(err) === "not_found"
          ? t("This instance no longer exists.")
          : err instanceof ApiFailure && err.message
            ? t("Setup could not start: %{reason}", { reason: serverText(err.message) })
            : t("Setup stopped unexpectedly. Try again."),
      );
      setLoading(false);
    },
  });
  const run = (request: () => Promise<PluginSetupSession>) => {
    setLoading(true);
    call.mutate(request);
  };

  // biome-ignore lint/correctness/useExhaustiveDependencies: a walk starts once per modal
  useEffect(() => {
    if (!started.current) {
      started.current = true;
      call.mutate(() => startSetup(slug, instanceId, step));
    }
  }, []);

  const screen = session?.screen ?? null;
  const done = session?.status === "done";
  const advance: Advance = (input) => {
    if (session && !loading) {
      run(() => advanceSetup(session, input));
    }
  };
  const poll = () => {
    if (session && !loading) {
      run(() => pollSetup(session));
    }
  };
  const latestPoll = useRef(poll);
  useEffect(() => {
    latestPoll.current = poll;
  });
  const pollAfter =
    session?.status === "active" && screen?.kind === "external_auth" && !loading && !refused
      ? Math.max(screen.poll_after_seconds, 1)
      : null;
  useEffect(() => {
    if (pollAfter === null) {
      return;
    }
    const timer = setTimeout(() => latestPoll.current(), pollAfter * 1000);
    return () => clearTimeout(timer);
  }, [pollAfter]);

  return (
    <div
      id={id}
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby={`${id}-title`}
    >
      <div className="modal-box max-w-xl">
        <h3 id={`${id}-title`} className="text-lg font-bold mb-4">
          {t("Set up")}
        </h3>

        {error && (
          <div id={`${id}-error`} role="alert" className="alert alert-error mb-4">
            <Hero name="exclamation-triangle" className="w-5 h-5" />
            <span>{error}</span>
          </div>
        )}

        {loading && (
          <div id={`${id}-loading`} className="flex justify-center py-6">
            <span className="loading loading-spinner loading-md" />
          </div>
        )}

        <div className={loading ? "opacity-50 pointer-events-none" : undefined}>
          {screen?.kind === "choice" && <ChoiceScreen screen={screen} onAdvance={advance} />}
          {screen?.kind === "form" && (
            <FormScreen key={shown} screen={screen} onAdvance={advance} />
          )}
          {screen?.kind === "external_auth" && (
            <ExternalAuthScreen screen={screen} onPopupClosed={() => latestPoll.current()} />
          )}
          {screen?.kind === "mapping" && (
            <MappingScreen key={shown} screen={screen} onAdvance={advance} />
          )}
          {screen?.kind === "done" && (
            <div id="setup-done" className="alert alert-success">
              <Hero name="check-circle" className="w-5 h-5" />
              <span>{screen.summary}</span>
            </div>
          )}
        </div>

        <div className="modal-action">
          {done ? (
            <button
              id="setup-close"
              type="button"
              className="btn btn-primary"
              onClick={() => onClose("done")}
            >
              {t("Close")}
            </button>
          ) : (
            <button
              id="setup-cancel"
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                // A running call decides which session there is to cancel.
                cancelling.current = true;
                if (!loading) {
                  finishCancel(session);
                }
              }}
            >
              {t("Cancel")}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

function ChoiceScreen({ screen, onAdvance }: { screen: Screen<"choice">; onAdvance: Advance }) {
  const t = useT();
  return (
    <>
      <p className="font-medium mb-3">{screen.title}</p>
      <ul className="space-y-2">
        {screen.options.map((option) => (
          <li key={option.id}>
            <button
              id={`setup-option-${option.id}`}
              type="button"
              className="btn btn-outline w-full justify-between h-auto py-3"
              onClick={() => onAdvance({ option_id: option.id })}
            >
              <span className="text-left">
                <span className="block font-medium">{option.label}</span>
                {option.detail && (
                  <span className="block text-xs text-base-content/60">{option.detail}</span>
                )}
                {/* Choosing approves these addresses, and the plugin supplied them. */}
                {option.endpoints.map((endpoint) => (
                  <span
                    key={endpoint.label}
                    className="mt-1 flex flex-wrap items-center gap-1 text-xs font-mono text-base-content/70"
                  >
                    {endpoint.label}
                    {endpoint.private && (
                      <span className="badge badge-warning badge-xs">{t("private network")}</span>
                    )}
                  </span>
                ))}
              </span>
              {option.badge && <span className="badge badge-ghost">{option.badge}</span>}
            </button>
          </li>
        ))}
      </ul>
    </>
  );
}

const initialValue = (field: PluginSetupField): string =>
  field.default_value ?? (field.field_type === "enum" ? (field.options[0] ?? "") : "");

function FormScreen({ screen, onAdvance }: { screen: Screen<"form">; onAdvance: Advance }) {
  const t = useT();
  const [values, setValues] = useState<Record<string, string>>(() =>
    Object.fromEntries(screen.fields.map((field) => [field.key, initialValue(field)])),
  );
  return (
    <>
      <p className="font-medium mb-3">{screen.title}</p>
      <form
        id="setup-form"
        onSubmit={(event: FormEvent) => {
          event.preventDefault();
          onAdvance(values);
        }}
      >
        <div className="space-y-3">
          {screen.fields.map((field) => (
            <SetupField
              key={field.key}
              field={field}
              value={values[field.key] ?? ""}
              onChange={(value) => setValues((current) => ({ ...current, [field.key]: value }))}
            />
          ))}
        </div>
        <div className="mt-4 flex justify-end">
          <button type="submit" className="btn btn-primary">
            {t("Continue")}
          </button>
        </div>
      </form>
    </>
  );
}

function SetupField({
  field,
  value,
  onChange,
}: {
  field: PluginSetupField;
  value: string;
  onChange: (value: string) => void;
}) {
  const common = { id: `setup_${field.key}`, name: field.key, label: field.label, value };
  switch (field.field_type) {
    case "enum":
      return (
        <FormSelect {...common} onChange={(e) => onChange(e.target.value)}>
          {field.options.map((option) => (
            <option key={option} value={option}>
              {option}
            </option>
          ))}
        </FormSelect>
      );
    case "text":
      return <FormTextarea {...common} onChange={(e) => onChange(e.target.value)} />;
    case "secret":
      return (
        <FormInput
          {...common}
          type="password"
          autoComplete="off"
          placeholder="••••••••"
          onChange={(e) => onChange(e.target.value)}
        />
      );
    default:
      return (
        <FormInput
          {...common}
          type={field.field_type === "url" ? "url" : "text"}
          onChange={(e) => onChange(e.target.value)}
        />
      );
  }
}

/** The sign-in page's address, unless the plugin sent something that is not a web page. */
function webUrl(url: string): string | null {
  return /^https?:\/\//i.test(url) ? url : null;
}

function ExternalAuthScreen({
  screen,
  onPopupClosed,
}: {
  screen: Screen<"external_auth">;
  onPopupClosed: () => void;
}) {
  const t = useT();
  const url = webUrl(screen.url);
  const closed = useRef(onPopupClosed);
  useEffect(() => {
    closed.current = onPopupClosed;
  });
  useEffect(() => {
    if (!url) {
      return;
    }
    const [width, height] = [800, 700];
    const left = Math.max(0, (window.screen.width - width) / 2);
    const top = Math.max(0, (window.screen.height - height) / 2);
    const popup = window.open(
      url,
      "mydia_external_auth",
      `width=${width},height=${height},left=${left},top=${top},toolbar=no,menubar=no,scrollbars=yes,resizable=yes`,
    );
    // A blocked popup returns null; the visible link covers that case.
    if (!popup) {
      return;
    }
    const check = setInterval(() => {
      if (popup.closed) {
        clearInterval(check);
        closed.current();
      }
    }, 500);
    return () => {
      clearInterval(check);
      if (!popup.closed) {
        popup.close();
      }
    };
  }, [url]);
  return (
    <div
      id="setup-external-auth"
      className="flex flex-col items-center gap-3 py-4 text-center"
      data-url={screen.url}
    >
      <span className="loading loading-dots loading-md" />
      <p>{screen.message || t("Finish signing in in the window that opened.")}</p>
      {url && (
        <a
          id="setup-external-auth-link"
          href={url}
          target="_blank"
          rel="noopener noreferrer"
          className="link link-primary text-sm"
        >
          {t("Open the sign-in page")}
        </a>
      )}
    </div>
  );
}

function MappingScreen({ screen, onAdvance }: { screen: Screen<"mapping">; onAdvance: Advance }) {
  const t = useT();
  const users = useQuery({ queryKey: mediaServersKeys.users, queryFn: listUsers });
  const [mapping, setMapping] = useState<Record<string, string>>(() =>
    Object.fromEntries(
      screen.accounts.map((account) => [
        account.id,
        screen.suggestions.find((s) => s.remote_account_id === account.id)?.user_id ?? "",
      ]),
    ),
  );
  return (
    <>
      <p className="font-medium mb-3">{screen.title}</p>
      <form
        id="setup-mapping-form"
        onSubmit={(event: FormEvent) => {
          event.preventDefault();
          onAdvance({ mapping });
        }}
      >
        <table className="table table-sm">
          <thead>
            <tr>
              <th>{t("Account")}</th>
              <th>{t("Mydia user")}</th>
            </tr>
          </thead>
          <tbody>
            {screen.accounts.map((account) => (
              <tr key={account.id}>
                <td>
                  {account.name}{" "}
                  {account.admin && (
                    <span className="badge badge-ghost badge-sm ml-1">{t("admin")}</span>
                  )}
                </td>
                <td>
                  <FormSelect
                    id={`setup-mapping-${account.id}`}
                    aria-label={account.name}
                    value={mapping[account.id] ?? ""}
                    onChange={(e) =>
                      setMapping((current) => ({ ...current, [account.id]: e.target.value }))
                    }
                  >
                    <option value="">{t("Not linked")}</option>
                    {users.data?.map((user) => (
                      <option key={user.id} value={user.id}>
                        {user.username}
                      </option>
                    ))}
                  </FormSelect>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        <div className="mt-4 flex justify-end">
          {/* Saving before the users arrive would submit links nobody has seen. */}
          <button type="submit" className="btn btn-primary" disabled={!users.isSuccess}>
            {t("Save links")}
          </button>
        </div>
      </form>
    </>
  );
}
