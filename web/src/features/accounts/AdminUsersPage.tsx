import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate, useSearch } from "@tanstack/react-router";
import { type FormEvent, type ReactNode, useEffect, useRef, useState } from "react";
import { api } from "../../api/client";
import type { components } from "../../api/schema";
import { type Role, useMe } from "../../app/auth";
import { registerEventInvalidations } from "../../app/events";
import { useT } from "../../i18n";
import { type Flash, FlashBanner, Modal, check, failureText, formatDate } from "./adminUi";

type AdminUser = components["schemas"]["AdminUser"];
type PasswordMode = components["schemas"]["PasswordModeBody"];
type RequestStats = components["schemas"]["UserRequestStats"];

const ROLES: Role[] = ["guest", "readonly", "user", "admin"];
/** `Mydia.Media.MediaCategory.all/0`. */
const CATEGORIES = ["movie", "tv_show", "anime_movie", "anime_series", "cartoon_movie", "cartoon_series"] as const;
const AGES = [0, 7, 12, 14, 16, 18] as const;

const label = (u: { display_name?: string | null; username?: string | null; email?: string | null }) =>
  u.display_name || u.username || u.email || "";

registerEventInvalidations("accounts.restrictions_changed", [["admin", "users"]]);

type Search = { q?: string; role?: Role };

function usersQuery(search: Search) {
  return {
    queryKey: ["admin", "users", search.q ?? "", search.role ?? ""],
    queryFn: async (): Promise<AdminUser[]> => {
      const { data, error } = await api.GET("/api/v1/accounts/users", {
        params: { query: { q: search.q, role: search.role } },
      });
      if (error || !data) throw new Error("could not load users", { cause: error });
      return data;
    },
  };
}

type Dialog =
  | { kind: "create" }
  | { kind: "role"; user: AdminUser }
  | { kind: "password"; user: AdminUser }
  | { kind: "twofa"; user: AdminUser }
  | { kind: "access"; user: AdminUser }
  | { kind: "delete"; user: AdminUser };

export function AdminUsersPage() {
  const t = useT();
  const me = useMe();
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const search = useSearch({ strict: false }) as Search;
  const [flash, setFlash] = useState<Flash | null>(null);
  const [dialog, setDialog] = useState<Dialog | null>(null);
  const [q, setQ] = useState(search.q ?? "");
  /** The `q` this component last pushed to the URL; a different URL `q` came from elsewhere (back/forward). */
  const pushed = useRef(search.q ?? "");
  useEffect(() => {
    const fromUrl = search.q ?? "";
    if (fromUrl !== pushed.current) {
      pushed.current = fromUrl;
      setQ(fromUrl);
    }
  }, [search.q]);
  useEffect(() => {
    if (q === pushed.current) return;
    const timer = setTimeout(() => {
      pushed.current = q;
      void navigate({
        to: "/admin/users",
        search: ((prev: Search) => ({ ...prev, q: q || undefined })) as never,
        replace: true,
      });
    }, 300);
    return () => clearTimeout(timer);
  }, [q, navigate]);

  const users = useQuery({ ...usersQuery(search), placeholderData: (previous) => previous });
  const requestStats = useQuery({
    queryKey: ["admin", "users", "request-stats"],
    retry: false,
    queryFn: async (): Promise<Record<string, RequestStats>> => {
      const { data, error } = await api.GET("/api/v1/requests/stats");
      if (error || !data) throw new Error("could not load request statistics", { cause: error });
      return Object.fromEntries(data.users.map((u) => [u.user_id, u]));
    },
  });

  useEffect(() => {
    document.title = `${t("Manage Users")} · Mydia`;
  }, [t]);

  const refresh = () => queryClient.invalidateQueries({ queryKey: ["admin", "users"] });
  const setSearch = (patch: Search) =>
    void navigate({
      to: "/admin/users",
      search: ((prev: Search) => ({ ...prev, ...patch })) as never,
      replace: true,
    });
  const notify = (text: string) => {
    setFlash({ kind: "info", text });
    void refresh();
  };
  const done = (text: string) => {
    setFlash({ kind: "info", text });
    setDialog(null);
    void refresh();
  };
  const fail = (text: string) => {
    setFlash({ kind: "error", text });
    setDialog(null);
  };

  const roleLabel = (role: string) =>
    ({ admin: t("Admin"), user: t("User"), readonly: t("Read Only"), guest: t("Guest") })[role] ?? role;
  const roleBadge = (role: string) =>
    ({ admin: "badge-error", user: "badge-primary", readonly: "badge-info", guest: "badge-warning" })[role] ??
    "badge-ghost";
  const adminCount = users.data?.filter((u) => u.role === "admin").length ?? 0;
  const lastAdmin = (user: AdminUser) => user.role === "admin" && adminCount <= 1;

  return (
    <div className="space-y-4 p-4">
      <div className="flex flex-col gap-4 md:flex-row md:items-center md:justify-between">
        <h1 className="text-3xl font-bold">{t("Administration")}</h1>
        <button type="button" className="btn btn-sm btn-primary" onClick={() => setDialog({ kind: "create" })}>
          {t("Create Local User")}
        </button>
      </div>
      <FlashBanner flash={flash} />

      <div className="alert alert-info">
        <div>
          <div className="font-semibold">{t("OIDC Auto-Registration")}</div>
          <div className="text-sm">
            {t("Users authenticating via OIDC will be automatically registered on first login.")}{" "}
            {t('Use "Create Local User" to manually create users with local authentication.')}
          </div>
        </div>
      </div>

      <div className="flex flex-col gap-2 sm:flex-row">
        <input
          type="text"
          className="input input-bordered w-full flex-1"
          value={q}
          placeholder={t("Search by username, email, or name...")}
          aria-label={t("Search users")}
          onChange={(e) => setQ(e.target.value)}
        />
        <select
          className="select select-bordered"
          aria-label={t("Filter by role")}
          value={search.role ?? "all"}
          onChange={(e) => setSearch({ role: e.target.value === "all" ? undefined : (e.target.value as Role) })}
        >
          <option value="all">{t("All Roles")}</option>
          {[...ROLES].reverse().map((r) => (
            <option key={r} value={r}>
              {roleLabel(r)}
            </option>
          ))}
        </select>
      </div>

      <div className="overflow-x-auto">
        <table className="table">
          <thead>
            <tr>
              <th>{t("User")}</th>
              <th>{t("Auth Type")}</th>
              <th>{t("Role")}</th>
              <th>{t("Requests")}</th>
              <th>{t("Last Login")}</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {users.data?.length === 0 && (
              <tr>
                <td colSpan={6}>{t("No users found")}</td>
              </tr>
            )}
            {users.data?.map((u) => {
              const secondFactor = u.has_totp || u.passkey_count > 0;
              const hasPassword = u.auth_type !== "oidc";
              return (
                <tr key={u.id} id={`user-${u.id}`}>
                  <td>
                    <div className="font-bold">{label(u)}</div>
                    <div className="text-sm text-base-content/70">{u.email}</div>
                    {u.display_name && u.display_name !== label(u) && (
                      <div className="text-xs text-base-content/50">{u.display_name}</div>
                    )}
                  </td>
                  <td>
                    <span className="font-mono text-sm">
                      {u.auth_type === "both" ? t("Local + SSO") : u.auth_type === "oidc" ? "OIDC" : t("Local")}
                    </span>
                    {secondFactor && (
                      <span className="badge badge-success badge-sm ml-1" title={t("Two-factor authentication is on")}>
                        2FA
                      </span>
                    )}
                    {u.passkey_count > 0 && (
                      <span className="badge badge-ghost badge-sm ml-1" title={t("Passkeys registered")}>
                        {t.nt("%{count} passkey", "%{count} passkeys", u.passkey_count)}
                      </span>
                    )}
                  </td>
                  <td>
                    <span className={`badge badge-lg ${roleBadge(u.role)}`}>{roleLabel(u.role)}</span>
                  </td>
                  <td className="text-sm" data-request-stats={u.id}>
                    {requestStats.data?.[u.id] ? requestStats.data[u.id].total : "-"}
                  </td>
                  <td className="text-sm">{formatDate(u.last_login_at) ?? t("Never")}</td>
                  <td>
                    <div className="flex flex-wrap justify-end gap-1">
                      <RowAction title={t("Edit role")} onClick={() => setDialog({ kind: "role", user: u })} />
                      {hasPassword && (
                        <RowAction title={t("Reset password")} onClick={() => setDialog({ kind: "password", user: u })} />
                      )}
                      {secondFactor && (
                        <RowAction
                          title={t("Reset two-factor authentication")}
                          onClick={() => setDialog({ kind: "twofa", user: u })}
                        />
                      )}
                      {u.role !== "admin" && (
                        <RowAction title={t("Library access")} onClick={() => setDialog({ kind: "access", user: u })} />
                      )}
                      {u.id !== me.data?.id && (
                        <RowAction
                          title={t("Delete user")}
                          destructive
                          onClick={() => setDialog({ kind: "delete", user: u })}
                        />
                      )}
                    </div>
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      {dialog?.kind === "create" && (
        <CreateUserModal onClose={() => setDialog(null)} onChanged={() => void refresh()} onFlash={setFlash} />
      )}
      {dialog?.kind === "role" && (
        <RoleModal
          user={dialog.user}
          isLastAdmin={lastAdmin(dialog.user)}
          roleLabel={roleLabel}
          onClose={() => setDialog(null)}
          onDone={done}
          onNotify={notify}
          onFail={fail}
        />
      )}
      {dialog?.kind === "password" && <ResetPasswordModal user={dialog.user} onClose={() => setDialog(null)} onDone={done} onNotify={notify} onFail={fail} />}
      {dialog?.kind === "twofa" && <ResetTwoFactorModal user={dialog.user} onClose={() => setDialog(null)} onDone={done} onNotify={notify} onFail={fail} />}
      {dialog?.kind === "access" && <AccessModal user={dialog.user} onClose={() => setDialog(null)} onDone={done} onNotify={notify} onFail={fail} />}
      {dialog?.kind === "delete" && <DeleteModal user={dialog.user} onClose={() => setDialog(null)} onDone={done} onNotify={notify} onFail={fail} />}
    </div>
  );
}

function RowAction({ title, onClick, destructive }: { title: string; onClick: () => void; destructive?: boolean }) {
  return (
    <button
      type="button"
      className={`btn btn-ghost btn-xs ${destructive ? "text-error" : ""}`}
      aria-label={title}
      title={title}
      onClick={onClick}
    >
      {title}
    </button>
  );
}

type ModalProps = {
  user: AdminUser;
  onClose: () => void;
  onDone: (text: string) => void;
  /** Flashes `text` and refreshes the list, leaving the dialog open. */
  onNotify: (text: string) => void;
  onFail: (text: string) => void;
};

function Actions({ onClose, children }: { onClose: () => void; children: ReactNode }) {
  const t = useT();
  return (
    <div className="modal-action">
      <button type="button" className="btn btn-ghost" onClick={onClose}>
        {t("Cancel")}
      </button>
      {children}
    </div>
  );
}

function GeneratedPassword({ heading, name, password, onDone }: { heading: string; name: string; password?: string | null; onDone: () => void }) {
  const t = useT();
  return (
    <>
      <div className="alert alert-success mb-4">
        <div className="flex-1">
          <div className="font-semibold">{heading}</div>
          <div className="mt-1 text-sm">
            {password ? t("Save the password below - it won't be shown again.") : t("The password has been updated.")}
          </div>
        </div>
      </div>
      {password && (
        <div className="form-control">
          <span className="label-text font-semibold">{name}</span>
          <div className="rounded-lg border-2 border-success bg-base-200 p-4">
            <code className="select-all font-mono text-lg">{password}</code>
          </div>
          <span className="label-text-alt">{t("Click to select and copy")}</span>
        </div>
      )}
      <div className="modal-action">
        <button type="button" className="btn btn-primary" onClick={onDone}>
          {t("Done")}
        </button>
      </div>
    </>
  );
}

function PasswordModeToggle({ mode, onChange }: { mode: PasswordMode; onChange: (m: PasswordMode) => void }) {
  const t = useT();
  return (
    <div className="mb-4 mt-6">
      <span className="label-text font-semibold">{t("Password Setup")}</span>
      <div role="radiogroup" aria-label={t("Password setup")} className="join mt-1 flex">
        {(
          [
            ["auto", t("Auto-Generate")],
            ["manual", t("Set Manually")],
          ] as const
        ).map(([value, text]) => (
          <input
            key={value}
            type="radio"
            name="password_mode"
            className="btn join-item"
            aria-label={text}
            checked={mode === value}
            onChange={() => onChange(value)}
          />
        ))}
      </div>
    </div>
  );
}

function ErrorLine({ text }: { text: string | null }) {
  if (!text) return null;
  return (
    <div role="alert" className="alert alert-error mb-4">
      <span>{text}</span>
    </div>
  );
}

function CreateUserModal({
  onClose,
  onChanged,
  onFlash,
}: {
  onClose: () => void;
  onChanged: () => void;
  onFlash: (f: Flash | null) => void;
}) {
  const t = useT();
  const [username, setUsername] = useState("");
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<Role>("guest");
  const [mode, setMode] = useState<PasswordMode>("auto");
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState<string | null>(null);
  /** Set once the user exists in auto mode: the password lives only in this state. */
  const [generated, setGenerated] = useState<string | null>(null);

  const create = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/accounts/users", {
        body: {
          username: username.trim(),
          email: email.trim(),
          role,
          password_mode: mode,
          ...(mode === "manual" ? { password, password_confirmation: confirm } : {}),
        },
      });
      check(response.ok && !!data, error);
      // The secret goes to component state, never into the mutation cache.
      setGenerated(data!.generated_password ?? null);
      return !!data!.generated_password;
    },
    gcTime: 0,
    onSuccess: (hasPassword) => {
      onChanged();
      if (hasPassword) {
        onFlash({ kind: "info", text: t("User created! Save the password shown below.") });
      } else {
        onFlash({ kind: "info", text: t("User created successfully.") });
        onClose();
      }
    },
    onError: (e: Error) => setError(e.message || t("Failed to create user")),
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    create.mutate();
  };

  return (
    <Modal id="create-user" title={t("Create Local User")} onClose={generated ? undefined : onClose}>
      {generated ? (
        <GeneratedPassword
          heading={t("User created successfully!")}
          name={t("Generated Password")}
          password={generated}
          onDone={onClose}
        />
      ) : (
        <form onSubmit={submit} noValidate>
          <ErrorLine text={error} />
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Username")}</span>
            <input
              className="input input-bordered w-full"
              value={username}
              placeholder="john_doe"
              onChange={(e) => setUsername(e.target.value)}
            />
          </label>
          <label className="form-control mt-4 w-full">
            <span className="label-text mb-1 block">{t("Email")}</span>
            <input
              type="email"
              className="input input-bordered w-full"
              value={email}
              placeholder="john@example.com"
              onChange={(e) => setEmail(e.target.value)}
            />
          </label>
          <label className="form-control mt-4 w-full">
            <span className="label-text mb-1 block">{t("Role")}</span>
            <select className="select select-bordered w-full" value={role} onChange={(e) => setRole(e.target.value as Role)}>
              <option value="guest">{t("Guest")}</option>
              <option value="readonly">{t("Read Only")}</option>
              <option value="user">{t("User")}</option>
              <option value="admin">{t("Admin")}</option>
            </select>
          </label>
          <PasswordModeToggle mode={mode} onChange={setMode} />
          {mode === "manual" ? (
            <>
              <label className="form-control w-full">
                <span className="label-text mb-1 block">{t("Password")}</span>
                <input
                  type="password"
                  className="input input-bordered w-full"
                  value={password}
                  placeholder={t("Enter password (min 8 characters)")}
                  onChange={(e) => setPassword(e.target.value)}
                />
              </label>
              <label className="form-control mt-4 w-full">
                <span className="label-text mb-1 block">{t("Confirm Password")}</span>
                <input
                  type="password"
                  className="input input-bordered w-full"
                  value={confirm}
                  placeholder={t("Re-enter password")}
                  onChange={(e) => setConfirm(e.target.value)}
                />
              </label>
            </>
          ) : (
            <div className="alert alert-info mt-4">
              <span className="text-sm">
                {t("A random password will be generated and displayed after creation.")}{" "}
                {t("The user can change it after first login.")}
              </span>
            </div>
          )}
          <Actions onClose={onClose}>
            <button type="submit" className="btn btn-primary" disabled={create.isPending}>
              {t("Create User")}
            </button>
          </Actions>
        </form>
      )}
    </Modal>
  );
}

function RoleModal({
  user,
  isLastAdmin,
  roleLabel,
  onClose,
  onDone,
  onFail,
}: ModalProps & { isLastAdmin: boolean; roleLabel: (r: string) => string }) {
  const t = useT();
  const [role, setRole] = useState<Role>(user.role);
  const change = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.PATCH("/api/v1/accounts/users/{id}/role", {
        params: { path: { id: user.id } },
        body: { role },
      });
      check(response.ok, error);
    },
    onSuccess: () => onDone(t("User role updated successfully.")),
    onError: (e) =>
      onFail(
        failureText(
          e,
          { "This is the only admin. Promote another user to admin first.": t("This is the only admin. Promote another user to admin first.") },
          t("Failed to update user role"),
        ),
      ),
  });
  return (
    <Modal
      id="edit-role"
      title={t("Edit User Role")}
      subtitle={t("Change role for %{user}", { user: label(user) })}
      onClose={onClose}
    >
      <form
        onSubmit={(e) => {
          e.preventDefault();
          change.mutate();
        }}
      >
        <label className="form-control w-full">
          <span className="label-text mb-1 block">{t("Role")}</span>
          <select
            className="select select-bordered w-full"
            value={role}
            disabled={isLastAdmin}
            onChange={(e) => setRole(e.target.value as Role)}
          >
            {ROLES.map((r) => (
              <option key={r} value={r}>
                {roleLabel(r)}
              </option>
            ))}
          </select>
        </label>
        {isLastAdmin && (
          <p role="note" className="mt-2 text-sm text-warning">
            {t("This is the only admin. Promote another user to admin first.")}
          </p>
        )}
        <Actions onClose={onClose}>
          <button type="submit" className="btn btn-primary" disabled={change.isPending || isLastAdmin}>
            {t("Update Role")}
          </button>
        </Actions>
      </form>
    </Modal>
  );
}

function ResetPasswordModal({ user, onClose, onNotify, onFail }: ModalProps) {
  const t = useT();
  const [mode, setMode] = useState<PasswordMode>("auto");
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState<string | null>(null);
  /** `undefined` until the reset succeeded; `null` when it was set manually. */
  const [result, setResult] = useState<string | null | undefined>(undefined);

  const reset = useMutation({
    mutationFn: async () => {
      const { data, error, response } = await api.POST("/api/v1/accounts/users/{id}/password", {
        params: { path: { id: user.id } },
        body: {
          password_mode: mode,
          ...(mode === "manual" ? { password, password_confirmation: confirm } : {}),
        },
      });
      check(response.ok, error);
      // The secret goes to component state, never into the mutation cache.
      const generated = data?.generated_password ?? null;
      setResult(generated);
      return generated !== null;
    },
    gcTime: 0,
    onSuccess: (generated) => {
      onNotify(generated ? t("Password reset! Save the password shown below.") : t("Password reset successfully."));
    },
    onError: (e: Error) => {
      if (e.message === "This user has no local password to reset") {
        onFail(t("This user has no local password to reset"));
      } else setError(e.message || t("Failed to reset password"));
    },
  });

  // Stays open to show the password once.
  if (result !== undefined) {
    return (
      <Modal id="reset-password" title={t("Reset Password")} subtitle={t("Reset password for %{user}", { user: label(user) })}>
        <GeneratedPassword
          heading={t("Password reset successfully!")}
          name={t("New Password")}
          password={result}
          onDone={onClose}
        />
      </Modal>
    );
  }
  return (
    <Modal
      id="reset-password"
      title={t("Reset Password")}
      subtitle={t("Reset password for %{user}", { user: label(user) })}
      onClose={onClose}
    >
      <ErrorLine text={error} />
      <PasswordModeToggle mode={mode} onChange={setMode} />
      <form
        onSubmit={(e) => {
          e.preventDefault();
          setError(null);
          reset.mutate();
        }}
      >
        {mode === "manual" ? (
          <>
            <label className="form-control w-full">
              <span className="label-text mb-1 block">{t("New Password")}</span>
              <input
                type="password"
                className="input input-bordered w-full"
                value={password}
                placeholder={t("Enter new password (min 8 characters)")}
                onChange={(e) => setPassword(e.target.value)}
              />
            </label>
            <label className="form-control mt-4 w-full">
              <span className="label-text mb-1 block">{t("Confirm New Password")}</span>
              <input
                type="password"
                className="input input-bordered w-full"
                value={confirm}
                placeholder={t("Re-enter new password")}
                onChange={(e) => setConfirm(e.target.value)}
              />
            </label>
            <div className="alert alert-warning mt-4">
              <span className="text-sm">{t("The old password will no longer work after reset.")}</span>
            </div>
          </>
        ) : (
          <div className="alert alert-warning">
            <span className="text-sm">
              {t("This will generate a new random password. The old password will no longer work.")}
            </span>
          </div>
        )}
        <Actions onClose={onClose}>
          <button type="submit" className="btn btn-warning" disabled={reset.isPending}>
            {t("Reset Password")}
          </button>
        </Actions>
      </form>
    </Modal>
  );
}

function ResetTwoFactorModal({ user, onClose, onDone, onFail }: ModalProps) {
  const t = useT();
  const reset = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.POST("/api/v1/accounts/users/{id}/reset-2fa", {
        params: { path: { id: user.id } },
      });
      check(response.ok, error);
    },
    onSuccess: () => onDone(t("Two-factor authentication turned off.")),
    onError: () => onFail(t("An error occurred")),
  });
  return (
    <Modal id="reset-2fa" title={t("Reset two-factor authentication")} subtitle={label(user)} onClose={onClose}>
      <p className="text-sm">
        {t(
          "Turn off two-factor authentication for this user? This removes their authenticator app and all their passkeys. They will sign in with only their password until they set it up again.",
        )}
      </p>
      <Actions onClose={onClose}>
        <button type="button" className="btn btn-warning" disabled={reset.isPending} onClick={() => reset.mutate()}>
          {t("Reset two-factor authentication")}
        </button>
      </Actions>
    </Modal>
  );
}

function DeleteModal({ user, onClose, onDone, onFail }: ModalProps) {
  const t = useT();
  const remove = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.DELETE("/api/v1/accounts/users/{id}", {
        params: { path: { id: user.id } },
      });
      check(response.ok, error);
    },
    onSuccess: () => onDone(t("User deleted successfully.")),
    onError: (e) =>
      onFail(
        failureText(
          e,
          { "You cannot delete your own account": t("You cannot delete your own account") },
          t("Failed to delete user"),
        ),
      ),
  });
  return (
    <Modal id="delete-user" title={t("Delete User")} onClose={onClose}>
      <p className="mb-4 text-sm text-base-content/70">
        {t("Are you sure you want to delete %{user}?", { user: label(user) })}
      </p>
      <div className="alert alert-error">
        <span className="text-sm">
          {t("This action cannot be undone. All data associated with this user will be deleted.")}
        </span>
      </div>
      <Actions onClose={onClose}>
        <button type="button" className="btn btn-error" disabled={remove.isPending} onClick={() => remove.mutate()}>
          {t("Delete User")}
        </button>
      </Actions>
    </Modal>
  );
}

function AccessModal({ user, onClose, onDone, onFail }: ModalProps) {
  const t = useT();
  const [categories, setCategories] = useState<string[]>(user.restrictions.allowed_categories ?? []);
  const [age, setAge] = useState<string>(user.restrictions.max_content_age?.toString() ?? "");

  const known = {
    "Admins always have full access": t("Admins always have full access"),
    "Choose an age rating from the list": t("Choose an age rating from the list"),
  };
  const categoryLabel: Record<(typeof CATEGORIES)[number], string> = {
    movie: t("Movies"),
    tv_show: t("TV shows"),
    anime_movie: t("Anime films"),
    anime_series: t("Anime series"),
    cartoon_movie: t("Cartoon films"),
    cartoon_series: t("Cartoon series"),
  };

  const save = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.PUT("/api/v1/accounts/users/{id}/restrictions", {
        params: { path: { id: user.id } },
        body: { allowed_categories: categories, max_content_age: age === "" ? null : Number(age) },
      });
      check(response.ok, error);
    },
    onSuccess: () => onDone(t("Access updated")),
    onError: (e) => onFail(failureText(e, known, t("An error occurred"))),
  });
  const clear = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.DELETE("/api/v1/accounts/users/{id}/restrictions", {
        params: { path: { id: user.id } },
      });
      check(response.ok, error);
    },
    onSuccess: () => onDone(t("Restrictions removed")),
    onError: (e) => onFail(failureText(e, known, t("An error occurred"))),
  });

  return (
    <Modal
      id="user-access"
      title={t("Library access for %{user}", { user: user.display_name || user.username || "" })}
      subtitle={t(
        "Restrict what this account can see, request, and play. Leaving both settings untouched gives full access.",
      )}
      onClose={onClose}
    >
      <form
        onSubmit={(e) => {
          e.preventDefault();
          save.mutate();
        }}
      >
        <fieldset>
          <legend className="label-text font-semibold">{t("Categories")}</legend>
          <p className="mb-2 text-sm opacity-70">{t("Tick nothing to allow every category.")}</p>
          <div className="flex flex-wrap gap-1">
            {CATEGORIES.map((c) => (
              <input
                key={c}
                type="checkbox"
                className="btn"
                aria-label={categoryLabel[c]}
                checked={categories.includes(c)}
                onChange={(e) => setCategories(e.target.checked ? [...categories, c] : categories.filter((x) => x !== c))}
              />
            ))}
          </div>
        </fieldset>
        <fieldset className="mt-6">
          <legend className="label-text font-semibold">{t("Maximum age rating")}</legend>
          <select
            className="select select-bordered mt-2 w-full"
            aria-label={t("Maximum age rating")}
            value={age}
            onChange={(e) => setAge(e.target.value)}
          >
            <option value="">{t("No limit")}</option>
            {AGES.map((a) => (
              <option key={a} value={a}>
                {a === 0 ? t("All ages") : `${a}+`}
              </option>
            ))}
          </select>
        </fieldset>
        <div className="modal-action">
          <button type="button" className="btn btn-ghost" disabled={clear.isPending} onClick={() => clear.mutate()}>
            {t("Remove all restrictions")}
          </button>
          <button type="button" className="btn" onClick={onClose}>
            {t("Cancel")}
          </button>
          <button type="submit" className="btn btn-primary" disabled={save.isPending}>
            {t("Save")}
          </button>
        </div>
      </form>
    </Modal>
  );
}
