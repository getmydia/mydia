import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, useEffect, useMemo, useState } from "react";
import { formatDisplay, useTimeDisplay } from "../../app/timeDisplay";
import { useT } from "../../i18n";
import { ApiFailure, Modal } from "../accounts/adminUi";
import {
  type AdminUser,
  applyMapping,
  createLink,
  deleteLink,
  type LinkUpdateInput,
  listAccounts,
  listLinks,
  listUsers,
  type MediaServerConfigInput,
  type MediaServerConfigView,
  mediaServersKeys,
  type RemoteAccountView,
  triggerWatchSync,
  type UserLinkView,
  updateConfig,
  updateLink,
  watchSyncStatus,
} from "./api";
import {
  healthStatusClass,
  healthStatusLabel,
  lastSyncedAt,
  userDisplayLabel,
  watchSyncDirection,
  watchSyncEnabled,
} from "./presentation";

function errorText(err: unknown, fallback: string): string {
  const message = err instanceof ApiFailure ? err.message : "";
  return message || fallback;
}

const linkName = (link: UserLinkView): string =>
  link.remote_username || link.remote_user_id || link.id;

function suggestionFor(account: RemoteAccountView, users: AdminUser[], taken: Set<string>): string {
  const name = (account.name ?? "").trim().toLowerCase();
  if (!name) {
    return "";
  }
  const match = users.find((u) => (u.username ?? "").trim().toLowerCase() === name);
  return match && !taken.has(match.id) ? match.id : "";
}

function initialMapping(
  accounts: RemoteAccountView[],
  links: UserLinkView[],
  users: AdminUser[],
): Record<string, string> {
  const byAccount = new Map<string, string>();
  for (const link of links) {
    if (link.remote_user_id) {
      byAccount.set(link.remote_user_id, link.user_id);
    }
  }
  const taken = new Set(byAccount.values());
  const result: Record<string, string> = {};
  for (const account of accounts) {
    const existing = byAccount.get(account.id);
    if (existing) {
      result[account.id] = existing;
    } else {
      const suggestion = suggestionFor(account, users, taken);
      result[account.id] = suggestion;
      if (suggestion) {
        taken.add(suggestion);
      }
    }
  }
  return result;
}

type LinkFormState = {
  editing: UserLinkView | null;
  userId: string;
  remoteUserId: string;
  remoteUsername: string;
  accessToken: string;
  enabled: boolean;
};

const emptyForm = (userId = ""): LinkFormState => ({
  editing: null,
  userId,
  remoteUserId: "",
  remoteUsername: "",
  accessToken: "",
  enabled: true,
});

export function LinksModal({
  server,
  onClose,
  onSaved,
}: {
  server: MediaServerConfigView;
  onClose: () => void;
  onSaved: (server: MediaServerConfigView) => void;
}) {
  const t = useT();
  const display = useTimeDisplay();
  const queryClient = useQueryClient();
  const [mapping, setMapping] = useState<Record<string, string>>({});
  const [form, setForm] = useState<LinkFormState | null>(null);
  const [flash, setFlash] = useState<{ kind: "info" | "error"; text: string } | null>(null);

  const links = useQuery({
    queryKey: mediaServersKeys.links(server.id),
    queryFn: () => listLinks(server.id),
  });
  const accounts = useQuery({
    queryKey: mediaServersKeys.accounts(server.id),
    queryFn: () => listAccounts(server.id),
    retry: false,
  });
  const users = useQuery({
    queryKey: mediaServersKeys.users,
    queryFn: listUsers,
  });
  const status = useQuery({
    queryKey: mediaServersKeys.watchSync(server.id),
    queryFn: () => watchSyncStatus(server.id),
  });

  const accountList = accounts.data ?? [];
  const linkList = links.data ?? [];
  const userList = users.data ?? [];

  useEffect(() => {
    if (!accounts.data) {
      return;
    }
    setMapping(initialMapping(accounts.data, links.data ?? [], users.data ?? []));
  }, [accounts.data, links.data, users.data]);

  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: mediaServersKeys.links(server.id) });
    void queryClient.invalidateQueries({ queryKey: mediaServersKeys.accounts(server.id) });
    void queryClient.invalidateQueries({ queryKey: mediaServersKeys.watchSync(server.id) });
    void queryClient.invalidateQueries({ queryKey: mediaServersKeys.runs });
    void queryClient.invalidateQueries({ queryKey: mediaServersKeys.configs });
  };

  const saveMapping = useMutation({
    mutationFn: () => {
      const body: Record<string, string | null> = {};
      for (const account of accountList) {
        const chosen = mapping[account.id] ?? "";
        body[account.id] = chosen || null;
      }
      return applyMapping(server.id, { mapping: body });
    },
    onSuccess: (saved) => {
      if (saved.length === 0) {
        setFlash({
          kind: "info",
          text: t("No accounts are linked to %{name}.", { name: server.name }),
        });
      } else {
        setFlash({
          kind: "info",
          text: t.npt(
            "",
            "Linked %{count} account on %{name}. Watched sync queued.",
            "Linked %{count} accounts on %{name}. Watched sync queued.",
            saved.length,
            { name: server.name },
          ),
        });
      }
      refresh();
    },
    onError: (err) => {
      setFlash({
        kind: "error",
        text: errorText(err, t("Could not save account links for %{name}.", { name: server.name })),
      });
    },
  });

  const saveLink = useMutation({
    mutationFn: (current: LinkFormState) => {
      if (current.editing) {
        const body: LinkUpdateInput = {
          remote_user_id: current.remoteUserId.trim() || null,
          remote_username: current.remoteUsername.trim() || null,
          access_token: current.accessToken.trim() || null,
          enabled: current.enabled,
        };
        return updateLink(server.id, current.editing.id, body);
      }
      return createLink(server.id, {
        user_id: current.userId,
        remote_user_id: current.remoteUserId.trim() || null,
        remote_username: current.remoteUsername.trim() || null,
        access_token: current.accessToken.trim() || null,
        enabled: current.enabled,
      });
    },
    onSuccess: () => {
      setForm(null);
      setFlash({ kind: "info", text: t("User link saved") });
      refresh();
    },
    onError: (err) => {
      setFlash({ kind: "error", text: errorText(err, t("Could not save the user link.")) });
    },
  });

  const removeLink = useMutation({
    mutationFn: (link: UserLinkView) => deleteLink(server.id, link.id),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("User link deleted") });
      refresh();
    },
    onError: (err) => {
      setFlash({ kind: "error", text: errorText(err, t("Could not delete the user link.")) });
    },
  });

  const toggleWatched = useMutation({
    mutationFn: (checked: boolean) => {
      const existing =
        server.connection_settings && typeof server.connection_settings === "object"
          ? (server.connection_settings as Record<string, unknown>)
          : {};
      const settings: Record<string, unknown> = {
        ...existing,
        sync_watched: checked,
        sync_watched_direction: watchSyncDirection(server.connection_settings),
      };
      // Generated schema types this object as empty, though the API accepts a JSON object.
      const connectionSettings = settings as MediaServerConfigInput["connection_settings"];
      return updateConfig(server.id, { connection_settings: connectionSettings });
    },
    onSuccess: (updated) => {
      onSaved(updated);
      void queryClient.invalidateQueries({ queryKey: mediaServersKeys.configs });
      void queryClient.invalidateQueries({ queryKey: mediaServersKeys.watchSync(server.id) });
      void queryClient.invalidateQueries({ queryKey: mediaServersKeys.health });
      setFlash({ kind: "info", text: t("Media server saved successfully") });
    },
    onError: (err) => {
      setFlash({ kind: "error", text: errorText(err, t("An error occurred")) });
    },
  });

  const trigger = useMutation({
    mutationFn: () => triggerWatchSync(server.id),
    onSuccess: () => {
      setFlash({ kind: "info", text: t("Watched sync queued for %{name}", { name: server.name }) });
      refresh();
    },
    onError: (err) => {
      setFlash({
        kind: "error",
        text: errorText(err, t("Failed to start watched sync for %{name}", { name: server.name })),
      });
    },
  });

  const ws = status.data;
  const watchedEnabled = ws ? ws.sync_watched : watchSyncEnabled(server.connection_settings);
  const lastSync = ws?.last_synced_at ?? lastSyncedAt(server.connection_settings);
  const userOptions = useMemo(
    () => userList.map((u) => ({ id: u.id, label: userDisplayLabel(u) })),
    [userList],
  );
  const usersById = useMemo(
    () => new Map(userList.map((u) => [u.id, userDisplayLabel(u)])),
    [userList],
  );

  const onSubmitLink = (e: FormEvent) => {
    e.preventDefault();
    if (!form) {
      return;
    }
    if (!form.editing && !form.userId) {
      setFlash({ kind: "error", text: t("Choose a Mydia user for this link.") });
      return;
    }
    saveLink.mutate(form);
  };

  const startEdit = (link: UserLinkView) => {
    setForm({
      editing: link,
      userId: link.user_id,
      remoteUserId: link.remote_user_id ?? "",
      remoteUsername: link.remote_username ?? "",
      accessToken: link.access_token ?? "",
      enabled: link.enabled,
    });
  };

  return (
    <Modal
      id="account-mapping-modal"
      icon="hero-user-group"
      title={server.type === "jellyfin" ? t("Jellyfin accounts") : t("Accounts")}
      subtitle={t(
        "Choose which Mydia user each Jellyfin account syncs watched status with. Jellyfin issues no per-user tokens, so the server API key reads each account and the mapping is what keeps histories apart.",
      )}
      onClose={onClose}
    >
      <div className="mt-4 space-y-5">
        {flash && (
          <div
            role={flash.kind === "error" ? "alert" : "status"}
            className={`alert ${flash.kind === "error" ? "alert-error" : "alert-success"}`}
          >
            <span>{flash.text}</span>
          </div>
        )}

        <section aria-label={t("Watch sync")} className="space-y-2 rounded-lg bg-base-200 p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h4 className="text-sm font-semibold">{t("Watch sync")}</h4>
            {ws && (
              <span className={`badge badge-sm ${healthStatusClass(ws.health.status)}`}>
                {healthStatusLabel(t, ws.health.status)}
              </span>
            )}
          </div>
          {status.isPending && (
            // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
            <span className="loading loading-spinner loading-sm" aria-label={t("Loading...")} />
          )}
          {status.isError && (
            <div role="alert" className="alert alert-error alert-sm">
              <span>{t("An error occurred")}</span>
            </div>
          )}
          {ws && (
            <dl className="grid grid-cols-2 gap-x-4 gap-y-1 text-xs sm:text-sm">
              <div>
                <dt className="text-base-content/60">{t("Direction")}</dt>
                <dd>{ws.direction}</dd>
              </div>
              <div>
                <dt className="text-base-content/60">{t("Links")}</dt>
                <dd>{ws.link_count}</dd>
              </div>
              <div>
                <dt className="text-base-content/60">
                  {t("Last synced %{time}", { time: "" }).trim()}
                </dt>
                <dd>{formatDisplay(ws.last_synced_at, "datetime", display)}</dd>
              </div>
              <div>
                <dt className="text-base-content/60">{t("Last mapping refresh")}</dt>
                <dd>{formatDisplay(ws.last_mapping_refresh_at, "datetime", display)}</dd>
              </div>
            </dl>
          )}
          <div className="flex flex-wrap items-center gap-2 pt-1">
            <label className="label cursor-pointer gap-2 py-0">
              <input
                type="checkbox"
                className="toggle toggle-primary toggle-sm"
                aria-label={t("Enable watched sync")}
                checked={watchedEnabled}
                disabled={toggleWatched.isPending}
                onChange={(e) => toggleWatched.mutate(e.target.checked)}
              />
              <span className="label-text text-sm">{t("Enable watched sync")}</span>
            </label>
            <button
              type="button"
              className="btn btn-sm btn-outline"
              onClick={() => trigger.mutate()}
              disabled={trigger.isPending}
            >
              {t("Trigger watched sync")}
            </button>
            {lastSync && (
              <span className="text-xs text-base-content/60">
                {t("Last synced %{time}", { time: formatDisplay(lastSync, "datetime", display) })}
              </span>
            )}
          </div>
        </section>

        <section aria-label={t("Remote accounts")} className="space-y-2">
          <div className="flex items-center justify-between">
            <h4 className="text-sm font-semibold">{t("Remote accounts")}</h4>
            {accounts.data && accountList.length > 0 && (
              <span className="text-xs text-base-content/50">{t("Mydia user")}</span>
            )}
          </div>
          {accounts.isPending && (
            <div className="flex items-center gap-2 py-4 text-sm text-base-content/70">
              <span className="loading loading-spinner loading-sm" />
              {t("Asking this server for its accounts...")}
            </div>
          )}
          {accounts.isError && (
            <div role="alert" className="alert alert-error">
              <span>
                {errorText(
                  accounts.error,
                  t("Could not read accounts from %{name}: %{reason}", {
                    name: server.name,
                    reason: t("An error occurred"),
                  }),
                )}
              </span>
            </div>
          )}
          {accounts.isSuccess && accountList.length === 0 && (
            <p className="py-4 text-center text-sm text-base-content/70">
              {t("This Jellyfin server reported no accounts, so there is nothing to map yet.")}
            </p>
          )}
          {accountList.length > 0 && (
            <>
              <div className="space-y-2">
                {accountList.map((account) => (
                  <div
                    key={account.id}
                    className="flex flex-col gap-2 rounded-lg bg-base-200 px-3 py-2 sm:flex-row sm:items-center sm:justify-between"
                  >
                    <div className="flex min-w-0 items-center gap-2">
                      <span className="truncate text-sm font-medium">{account.label}</span>
                      {account.admin && (
                        <span className="badge badge-warning badge-xs">{t("owner")}</span>
                      )}
                    </div>
                    <select
                      aria-label={`${t("Mydia user")} ${account.label}`}
                      className="select select-bordered select-sm w-full sm:w-56"
                      value={mapping[account.id] ?? ""}
                      onChange={(e) =>
                        setMapping((prev) => ({ ...prev, [account.id]: e.target.value }))
                      }
                    >
                      <option value="">{t("Don't sync")}</option>
                      {userOptions.map((u) => (
                        <option key={u.id} value={u.id}>
                          {u.label}
                        </option>
                      ))}
                    </select>
                  </div>
                ))}
              </div>
              <button
                type="button"
                className="btn btn-primary btn-sm"
                onClick={() => saveMapping.mutate()}
                disabled={saveMapping.isPending}
              >
                {saveMapping.isPending ? t("Saving...") : t("Save links")}
              </button>
            </>
          )}
        </section>

        <section aria-label={t("User links")} className="space-y-2">
          <div className="flex items-center justify-between">
            <h4 className="text-sm font-semibold">{t("User links")}</h4>
            <button
              type="button"
              className="btn btn-outline btn-sm"
              onClick={() => setForm(emptyForm())}
            >
              {t("Add link")}
            </button>
          </div>
          {links.isPending && (
            // biome-ignore lint/a11y/useAriaPropsSupportedByRole: mirrors Elixir markup (UI parity)
            <span className="loading loading-spinner loading-sm" aria-label={t("Loading...")} />
          )}
          {links.isError && (
            <div role="alert" className="alert alert-error">
              <span>{errorText(links.error, t("An error occurred"))}</span>
            </div>
          )}
          {links.isSuccess && linkList.length === 0 && (
            <p className="py-2 text-sm text-base-content/70">{t("No links yet")}</p>
          )}
          {linkList.length > 0 && (
            <div className="overflow-x-auto">
              <table className="table table-xs">
                <thead>
                  <tr>
                    <th>{t("Remote account")}</th>
                    <th>{t("Mydia user")}</th>
                    <th>{t("Access token")}</th>
                    <th>{t("Status")}</th>
                    <th />
                  </tr>
                </thead>
                <tbody>
                  {linkList.map((link) => (
                    <tr key={link.id}>
                      <td>
                        <div className="font-medium">
                          {link.remote_username || link.remote_user_id || "—"}
                        </div>
                        {link.remote_username && link.remote_user_id && (
                          <div className="text-xs text-base-content/50">{link.remote_user_id}</div>
                        )}
                      </td>
                      <td>{usersById.get(link.user_id) ?? link.user_id}</td>
                      <td>{link.access_token ? t("Configured") : t("Not set")}</td>
                      <td>
                        <span
                          className={`badge badge-xs ${link.enabled ? "badge-success" : "badge-ghost"}`}
                        >
                          {link.enabled
                            ? t.pt("server status", "Active")
                            : t.pt("server status", "Inactive")}
                        </span>
                      </td>
                      <td className="flex items-center justify-end gap-1">
                        <button
                          type="button"
                          className="btn btn-ghost btn-xs"
                          aria-label={`${t("Edit")} ${linkName(link)}`}
                          onClick={() => startEdit(link)}
                        >
                          {t("Edit")}
                        </button>
                        <button
                          type="button"
                          className="btn btn-ghost btn-xs text-error"
                          aria-label={`${t("Delete")} ${linkName(link)}`}
                          onClick={() => removeLink.mutate(link)}
                          disabled={removeLink.isPending}
                        >
                          {t("Delete")}
                        </button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}

          {form && (
            <form
              onSubmit={onSubmitLink}
              className="space-y-3 rounded-lg border border-base-300 p-3"
            >
              <h5 className="text-sm font-semibold">
                {form.editing ? t("Edit link") : t("Add link")}
              </h5>
              {!form.editing && (
                <label className="form-control w-full">
                  <span className="label-text text-sm">{t("Mydia user")}</span>
                  <select
                    aria-label={`${t("Mydia user")} for link`}
                    className="select select-bordered select-sm w-full"
                    value={form.userId}
                    onChange={(e) => setForm({ ...form, userId: e.target.value })}
                  >
                    <option value="">{t("Select a user")}</option>
                    {userOptions.map((u) => (
                      <option key={u.id} value={u.id}>
                        {u.label}
                      </option>
                    ))}
                  </select>
                </label>
              )}
              <label className="form-control w-full">
                <span className="label-text text-sm">{t("Remote account ID")}</span>
                <input
                  className="input input-bordered input-sm w-full"
                  value={form.remoteUserId}
                  onChange={(e) => setForm({ ...form, remoteUserId: e.target.value })}
                />
              </label>
              <label className="form-control w-full">
                <span className="label-text text-sm">{t("Remote username")}</span>
                <input
                  className="input input-bordered input-sm w-full"
                  value={form.remoteUsername}
                  onChange={(e) => setForm({ ...form, remoteUsername: e.target.value })}
                />
              </label>
              <label className="form-control w-full">
                <span className="label-text text-sm">{t("Access token")}</span>
                <input
                  type="password"
                  className="input input-bordered input-sm w-full"
                  value={form.accessToken}
                  onChange={(e) => setForm({ ...form, accessToken: e.target.value })}
                />
              </label>
              <label className="label cursor-pointer justify-start gap-2 py-0">
                <input
                  type="checkbox"
                  className="checkbox checkbox-sm"
                  checked={form.enabled}
                  onChange={(e) => setForm({ ...form, enabled: e.target.checked })}
                />
                <span className="label-text text-sm">{t("Enabled")}</span>
              </label>
              <div className="flex justify-end gap-2">
                <button
                  type="button"
                  className="btn btn-ghost btn-sm"
                  onClick={() => setForm(null)}
                >
                  {t("Cancel")}
                </button>
                <button
                  type="submit"
                  className="btn btn-primary btn-sm"
                  disabled={saveLink.isPending}
                >
                  {saveLink.isPending ? t("Saving...") : t("Save")}
                </button>
              </div>
            </form>
          )}
        </section>

        <div className="modal-action">
          <button type="button" className="btn btn-ghost" onClick={onClose}>
            {t("Close")}
          </button>
        </div>
      </div>
    </Modal>
  );
}
