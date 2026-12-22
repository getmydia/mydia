import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef, useState } from "react";
import { useMe } from "../../app/auth";
import { t as globalT, useT } from "../../i18n";
import { type Flash, FlashBanner, Modal } from "../accounts/adminUi";
import { AppLink } from "./AdminKit";
import {
  connectPoll,
  connectStart,
  disconnect,
  listAccountLinks,
  listConnectable,
  listGrants,
  type PluginConnectable,
  pluginErrorMessage,
  pluginsKeys,
  revokeGrant,
} from "./api";
import { HeroIcon } from "./HeroIcon";
import { pageWriteSurface } from "./presentation";

type ConnectState = {
  slug: string;
  name: string;
  user_code?: string;
  device_code?: string;
  verification_url?: string | null;
  interval_ms?: number;
  expires_at?: number;
  error?: string;
};

function linkBadgeClass(status: string): string {
  switch (status) {
    case "active":
      return "badge-success badge-outline";
    case "error":
      return "badge-error";
    default:
      return "badge-ghost";
  }
}

function LinkStatusBadge({ status }: { status: string }) {
  const t = useT();
  const label =
    status === "active"
      ? t.pt("plugin instance", "Active")
      : status === "error"
        ? t("Needs attention")
        : t.pt("plugin instance", "Paused");
  return <span className={`badge badge-sm ${linkBadgeClass(status)}`}>{label}</span>;
}

// SIMPLIFIED(page:/integrations): PluginAccountLinkView carries no instance name and a non-admin cannot list plugin names, so a linked account shows the plugin slug instead of Elixir's "instance (plugin)"; admin-granted links are listed as in Elixir.
export function IntegrationsPage() {
  const t = useT();
  const me = useMe();
  const queryClient = useQueryClient();
  const [flash, setFlash] = useState<Flash | null>(null);
  const [connect, setConnect] = useState<ConnectState | null>(null);
  const [pollToken, setPollToken] = useState(0);
  const [disconnectTarget, setDisconnectTarget] = useState<PluginConnectable | null>(null);
  const connectRef = useRef<ConnectState | null>(null);
  connectRef.current = connect;

  useEffect(() => {
    document.title = `${t("Integrations")} · Mydia`;
  }, [t]);

  const connectable = useQuery({ queryKey: pluginsKeys.connectable, queryFn: listConnectable });
  const accountLinks = useQuery({ queryKey: pluginsKeys.accountLinks, queryFn: listAccountLinks });
  const grants = useQuery({ queryKey: pluginsKeys.grants, queryFn: listGrants });

  const invalidateConnectable = () =>
    queryClient.invalidateQueries({ queryKey: pluginsKeys.connectable });

  const startMutation = useMutation({
    mutationFn: (pc: PluginConnectable) => connectStart(pc.slug),
    onSuccess: (code, pc) => {
      setConnect({
        slug: pc.slug,
        name: pc.name,
        user_code: code.user_code,
        device_code: code.device_code,
        verification_url: code.verification_url,
        interval_ms: code.interval_ms,
        expires_at: Date.now() + code.expires_in_s * 1000,
      });
    },
    onError: (_err, pc) => {
      setConnect({
        slug: pc.slug,
        name: pc.name,
        error: t("Could not start the connection. Please try again."),
      });
    },
  });

  const disconnectMutation = useMutation({
    mutationFn: (pc: PluginConnectable) => disconnect(pc.slug),
    onSuccess: () => {
      setDisconnectTarget(null);
      setConnect(null);
      setFlash({ kind: "info", text: t("Disconnected.") });
      void invalidateConnectable();
    },
    onError: (err) => {
      setDisconnectTarget(null);
      setFlash({ kind: "error", text: pluginErrorMessage(err, t("An error occurred")) });
    },
  });

  const revokeMutation = useMutation({
    mutationFn: (id: string) => revokeGrant(id),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: pluginsKeys.grants });
    },
    onError: (err) => {
      setFlash({ kind: "error", text: pluginErrorMessage(err, t("An error occurred")) });
    },
  });

  // biome-ignore lint/correctness/useExhaustiveDependencies: bumping pollToken schedules the next device-code poll
  useEffect(() => {
    const state = connect;
    if (!state || state.error || !state.user_code) {
      return;
    }
    if ((state.expires_at ?? 0) <= Date.now()) {
      setConnect({
        slug: state.slug,
        name: state.name,
        error: globalT("The code expired. Please try again."),
      });
      return;
    }
    const slug = state.slug;
    const timer = setTimeout(async () => {
      try {
        const outcome = await connectPoll(slug, {
          user_code: state.user_code as string,
          device_code: state.device_code ?? null,
        });
        const current = connectRef.current;
        if (!current || current.slug !== slug || current.error) {
          return;
        }
        switch (outcome.status) {
          case "connected":
            setConnect(null);
            setFlash({ kind: "info", text: globalT("%{name} connected.", { name: state.name }) });
            void queryClient.invalidateQueries({ queryKey: pluginsKeys.connectable });
            break;
          case "slow_down":
            setConnect({
              ...current,
              interval_ms: Math.min((current.interval_ms ?? 5000) * 2, 30_000),
            });
            setPollToken((value) => value + 1);
            break;
          case "expired":
            setConnect({
              slug: current.slug,
              name: current.name,
              error: globalT("The code expired. Please try again."),
            });
            break;
          case "denied":
            setConnect({
              slug: current.slug,
              name: current.name,
              error: globalT("Authorization was denied."),
            });
            break;
          default:
            setPollToken((value) => value + 1);
        }
      } catch {
        const current = connectRef.current;
        if (current && current.slug === slug && !current.error) {
          setPollToken((value) => value + 1);
        }
      }
    }, state.interval_ms ?? 5000);
    return () => clearTimeout(timer);
  }, [connect, pollToken, queryClient]);

  const items = connectable.data ?? [];
  const links = accountLinks.data ?? [];
  const grantList = grants.data ?? [];
  const isAdmin = me.data?.role === "admin";

  return (
    <div className="mx-auto max-w-4xl">
      <div className="mb-6 flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <div>
          <h1 className="text-3xl font-bold">{t("Integrations")}</h1>
          <p className="mt-1 text-base-content/70">
            {t("Connect external services to sync your watch history.")}
          </p>
        </div>
      </div>

      <FlashBanner flash={flash} />

      <div className="card bg-base-100 shadow-sm">
        <div className="card-body">
          <h2 className="card-title mb-4 text-lg">
            <HeroIcon name="puzzle-piece" className="w-5 h-5" />
            {t("Integrations")}
          </h2>

          <div className="space-y-4">
            {connectable.isPending && (
              // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
              <span className="loading loading-spinner" aria-label={t("Loading...")} />
            )}
            {connectable.isError && (
              <div role="alert" className="alert alert-error">
                <span>{t("An error occurred")}</span>
              </div>
            )}

            {connectable.isSuccess &&
              accountLinks.isSuccess &&
              items.length === 0 &&
              links.length === 0 && (
                <div id="integrations-empty" className="text-sm text-base-content/60">
                  {isAdmin ? (
                    <>
                      <p>
                        {t("No integrations yet. Install a plugin that connects to a service.")}
                      </p>
                      <AppLink
                        id="integrations-browse-plugins"
                        to="/admin/plugins"
                        className="btn btn-sm btn-outline mt-2"
                      >
                        <HeroIcon name="puzzle-piece" className="w-4 h-4" />
                        {t("Browse plugins")}
                      </AppLink>
                    </>
                  ) : (
                    <p>
                      {t(
                        "No integrations are available yet. Ask your administrator to install one.",
                      )}
                    </p>
                  )}
                </div>
              )}

            {items.map((pc, index) => {
              const state = connect && connect.slug === pc.slug ? connect : null;
              return (
                <div key={pc.slug} id={`plugin-conn-${pc.slug}`} className="pt-2">
                  {index > 0 && <div className="divider my-1" />}
                  <h3 className="mb-1 font-medium">{pc.name}</h3>
                  <p className="mb-3 text-sm text-base-content/60">
                    {t(
                      "This connection is managed by the third-party plugin %{name}; it will be able to read your watch history and mark items watched in Mydia on your behalf.",
                      { name: pc.name },
                    )}
                  </p>

                  {state?.error ? (
                    <div
                      id={`plugin-conn-error-${pc.slug}`}
                      role="alert"
                      className="alert alert-error"
                    >
                      <HeroIcon name="exclamation-circle" className="w-5 h-5" />
                      <span>{state.error}</span>
                    </div>
                  ) : state?.user_code ? (
                    <div
                      id={`plugin-conn-pending-${pc.slug}`}
                      className="space-y-3 rounded-lg bg-base-200 p-4 text-center"
                    >
                      <p className="text-sm text-base-content/70">
                        {t("Go to the following URL and enter the code below:")}
                      </p>
                      {state.verification_url && (
                        <a
                          href={state.verification_url}
                          target="_blank"
                          rel="noopener noreferrer"
                          className="link link-primary text-sm"
                        >
                          {state.verification_url}
                        </a>
                      )}
                      <div className="py-2">
                        <code className="font-mono text-3xl font-bold tracking-widest select-all">
                          {state.user_code}
                        </code>
                      </div>
                      <div className="flex items-center justify-center gap-2 text-sm text-base-content/60">
                        <span className="loading loading-spinner loading-xs" />
                        {t("Waiting for authorization...")}
                      </div>
                      <button
                        type="button"
                        className="btn btn-ghost btn-sm"
                        onClick={() => setConnect(null)}
                      >
                        {t("Cancel")}
                      </button>
                    </div>
                  ) : pc.connection && pc.connection.status === "active" ? (
                    <div
                      id={`plugin-conn-connected-${pc.slug}`}
                      className="flex items-center justify-between"
                    >
                      <span className="badge badge-success gap-1">
                        <HeroIcon name="check-circle" className="w-3 h-3" />
                        {t("Connected")}
                      </span>
                      <button
                        type="button"
                        className="btn btn-outline btn-error btn-sm"
                        onClick={() => setDisconnectTarget(pc)}
                      >
                        {t("Disconnect")}
                      </button>
                    </div>
                  ) : pc.connection && pc.connection.status === "error" ? (
                    <div
                      id={`plugin-conn-errored-${pc.slug}`}
                      className="flex items-center justify-between"
                    >
                      <span className="badge badge-error gap-1">
                        <HeroIcon name="exclamation-triangle" className="w-3 h-3" />
                        {t("Needs reconnect")}
                      </span>
                      <button
                        type="button"
                        className="btn btn-primary btn-sm"
                        disabled={startMutation.isPending}
                        onClick={() => startMutation.mutate(pc)}
                      >
                        {t("Reconnect")}
                      </button>
                    </div>
                  ) : (
                    <button
                      id={`plugin-conn-connect-${pc.slug}`}
                      type="button"
                      className="btn btn-primary btn-sm"
                      disabled={startMutation.isPending}
                      onClick={() => startMutation.mutate(pc)}
                    >
                      <HeroIcon name="link" className="w-4 h-4" />
                      {t("Connect %{name}", { name: pc.name })}
                    </button>
                  )}
                </div>
              );
            })}

            {links.length > 0 && <div className="divider my-2" />}
            {links.length > 0 && (
              <div id="account-links" className="space-y-2">
                <h3 className="font-semibold">{t("Linked accounts")}</h3>
                <p className="text-sm text-base-content/70">
                  {t(
                    "An administrator linked these accounts to you. Watch history syncs for each of them.",
                  )}
                </p>
                <ul className="divide-y divide-base-200">
                  {links.map((link) => (
                    <li
                      key={link.id}
                      id={`account-link-${link.id}`}
                      className="flex items-center justify-between gap-2 py-2 text-sm"
                    >
                      <span>
                        <span className="font-medium">
                          {link.external_username || link.external_user_id}
                        </span>{" "}
                        <span className="text-base-content/60">
                          {t("on %{plugin}", { plugin: link.plugin_slug })}
                        </span>
                      </span>
                      <LinkStatusBadge status={link.status} />
                    </li>
                  ))}
                </ul>
              </div>
            )}
          </div>
        </div>
      </div>

      {grantList.length > 0 && (
        <div id="plugin-permissions" className="card mt-6 bg-base-100 shadow-sm">
          <div className="card-body">
            <h2 className="card-title text-lg">
              <HeroIcon name="shield-check" className="w-5 h-5" />
              {t("Plugin permissions")}
            </h2>
            <p className="text-sm text-base-content/60">
              {t("Changes these plugins may make for you without asking.")}
            </p>
            <ul className="divide-y divide-base-300">
              {grantList.map((grant) => (
                <li
                  key={grant.id}
                  id={`plugin-grant-${grant.id}`}
                  className="flex flex-wrap items-center gap-3 py-2 text-sm"
                >
                  <span className="font-medium">{grant.plugin_slug}</span>
                  <span className="flex-1">{pageWriteSurface(grant.surface)}</span>
                  <span className="badge badge-ghost badge-sm">{t("Always")}</span>
                  <button
                    id={`revoke-grant-${grant.id}`}
                    type="button"
                    className="btn btn-ghost btn-xs"
                    disabled={revokeMutation.isPending}
                    onClick={() => revokeMutation.mutate(grant.id)}
                  >
                    {t("Revoke")}
                  </button>
                </li>
              ))}
            </ul>
          </div>
        </div>
      )}

      {disconnectTarget && (
        <Modal
          id="disconnect-confirm"
          title={t("Disconnect")}
          onClose={() => setDisconnectTarget(null)}
        >
          <p className="text-sm">{t("Disconnect %{name}?", { name: disconnectTarget.name })}</p>
          <div className="mt-6 flex justify-end gap-2">
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => setDisconnectTarget(null)}
            >
              {t("Cancel")}
            </button>
            <button
              type="button"
              className="btn btn-error"
              disabled={disconnectMutation.isPending}
              onClick={() => disconnectMutation.mutate(disconnectTarget)}
            >
              {t("Disconnect")}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}
