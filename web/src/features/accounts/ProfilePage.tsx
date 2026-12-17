import { useMutation, useQueryClient } from "@tanstack/react-query";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import { api } from "../../api/client";
import { type User, meQuery, useBootstrap, useMe } from "../../app/auth";
import { resolveLocale, setLocale, useT } from "../../i18n";
import { AddDefaultsCard } from "./AddDefaultsCard";
import { errorMessage } from "./messages";
import { OidcSection, PasskeysSection } from "./ProfilePasskeys";
import { TwoFactorSection } from "./ProfileTwoFactor";

/** A server error body's message; anything else (a network error) is not shown raw. */
class ApiFailure extends Error {
  constructor(message: string | undefined, cause: unknown) {
    super(message ?? "", { cause });
  }
}

type Flash = { kind: "info" | "error"; text: string };
type Prefs = Record<string, unknown>;

/** Names as Elixir's `Mydia.Accounts.Themes.builtin/0`; slots from `app/theme.ts`. */
const LIGHT_THEMES = [
  ["mydia-light", "Mydia Light"],
  ["nord", "Nord"],
  ["emerald", "Emerald"],
  ["zinc-light", "Zinc Light"],
] as const;
const DARK_THEMES = [
  ["mydia-dark", "Mydia Dark"],
  ["mydia-oled", "Mydia OLED"],
  ["dim", "Dim"],
  ["dracula", "Dracula"],
  ["night", "Night"],
  ["sunset", "Sunset"],
  ["frappe", "Catppuccin Frappé"],
  ["macchiato", "Catppuccin Macchiato"],
  ["mocha", "Catppuccin Mocha"],
  ["zinc-dark", "Zinc Dark"],
] as const;

/** `Mydia.Locale` native names. */
export const LANGUAGES: [string, string][] = [
  ["en", "English"],
  ["es", "Español"],
  ["pt_BR", "Português (Brasil)"],
  ["sr", "Српски"],
  ["cnr", "Crnogorski"],
];

const str = (v: unknown, fallback: string) => (typeof v === "string" && v !== "" ? v : fallback);

function timeZones(current: string): string[] {
  const zones = (Intl as { supportedValuesOf?: (k: string) => string[] }).supportedValuesOf?.("timeZone") ?? [];
  const all = zones.includes("UTC") ? zones : ["UTC", ...zones];
  return current && !all.includes(current) ? [current, ...all] : all;
}

function formatDateTime(date: Date, prefs: Prefs, locale: string): string {
  const clock = str(prefs.clock_format, "auto");
  const zone = str(prefs.time_zone, "");
  try {
    return new Intl.DateTimeFormat(locale.replace("_", "-"), {
      dateStyle: "medium",
      timeStyle: "short",
      ...(clock === "auto" ? {} : { hour12: clock === "12" }),
      ...(zone ? { timeZone: zone } : {}),
    }).format(date);
  } catch {
    return date.toISOString();
  }
}

function Card({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="card bg-base-100 shadow-sm">
      <div className="card-body">
        <h2 className="card-title mb-4 text-lg">{title}</h2>
        {children}
      </div>
    </section>
  );
}

function Hint({ children }: { children: ReactNode }) {
  return <p className="mb-3 text-sm text-base-content/60">{children}</p>;
}

/** A joined row of radio buttons, as Elixir's segmented control. */
function Segmented({
  name,
  label,
  value,
  options,
  onChange,
}: {
  name: string;
  label: string;
  value: string;
  options: { value: string; label: string }[];
  onChange: (value: string) => void;
}) {
  return (
    <div role="radiogroup" aria-label={label} className="join join-vertical w-full sm:join-horizontal sm:w-auto">
      {options.map((o) => (
        <label key={o.value} className={`btn join-item${o.value === value ? " btn-primary" : ""}`}>
          <input
            type="radio"
            name={name}
            value={o.value}
            checked={o.value === value}
            onChange={() => onChange(o.value)}
            className="sr-only"
          />
          {o.label}
        </label>
      ))}
    </div>
  );
}

function ThemeGallery({
  title,
  slot,
  themes,
  selected,
  inUse,
  onPick,
}: {
  title: string;
  slot: "light" | "dark";
  themes: readonly (readonly [string, string])[];
  selected: string;
  inUse: boolean;
  onPick: (id: string) => void;
}) {
  const t = useT();
  return (
    <fieldset className="mt-6">
      <legend className="mb-3 flex items-center gap-2 text-sm font-medium">
        {title}
        {inUse && <span className="badge badge-primary badge-sm">{t("In use")}</span>}
      </legend>
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4">
        {themes.map(([id, label]) => (
          <label key={id} className="group cursor-pointer">
            <input
              type="radio"
              name={`${slot}_theme`}
              value={id}
              checked={id === selected}
              onChange={() => onPick(id)}
              className="peer sr-only"
            />
            <div className="rounded-box ring-offset-2 ring-offset-base-100 transition peer-checked:ring-2 peer-checked:ring-primary peer-focus-visible:ring-2 peer-focus-visible:ring-base-content/40">
              <div data-theme={id} className="rounded-box border border-base-300 bg-base-200 p-2 text-base-content">
                <div className="flex gap-2">
                  <div className="aspect-[2/3] w-8 shrink-0 rounded bg-base-300" />
                  <div className="flex-1 space-y-1.5">
                    <div className="h-2 w-3/4 rounded bg-base-content/70" />
                    <div className="h-2 w-1/2 rounded bg-base-content/30" />
                    <div className="h-3 w-10 rounded bg-primary" />
                  </div>
                </div>
              </div>
            </div>
            <span className="mt-2 block text-sm">{label}</span>
          </label>
        ))}
      </div>
    </fieldset>
  );
}

function ProfileForm({ me, onFlash }: { me: User; onFlash: (f: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const [displayName, setDisplayName] = useState(me.display_name ?? "");
  const [avatarUrl, setAvatarUrl] = useState(me.avatar_url ?? "");
  const [error, setError] = useState<string | null>(null);
  const save = useMutation({
    mutationFn: async () => {
      const { data, error } = await api.PATCH("/api/v1/accounts/me", {
        body: { display_name: displayName.trim(), avatar_url: avatarUrl.trim() },
      });
      if (error || !data) throw new ApiFailure(errorMessage(error), error);
      return data;
    },
    onSuccess: (user) => {
      queryClient.setQueryData(meQuery.queryKey, user);
      setError(null);
      onFlash({ kind: "info", text: t("Profile updated successfully") });
    },
    onError: (e: Error) => setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred")),
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    save.mutate();
  };
  return (
    <Card title={t("Edit Profile")}>
      <form onSubmit={submit} className="space-y-4">
        <label className="form-control w-full">
          <span className="label-text mb-1 block font-medium">{t("Display Name")}</span>
          <input
            className="input input-bordered w-full"
            value={displayName}
            placeholder={t("Your display name")}
            onChange={(e) => setDisplayName(e.target.value)}
          />
        </label>
        <label className="form-control w-full">
          <span className="label-text mb-1 block font-medium">{t("Avatar URL")}</span>
          <input
            className="input input-bordered w-full"
            value={avatarUrl}
            placeholder={t("https://example.com/avatar.jpg")}
            onChange={(e) => setAvatarUrl(e.target.value)}
          />
        </label>
        {error && (
          <p role="alert" className="text-sm text-error">
            {error}
          </p>
        )}
        <button type="submit" className="btn btn-primary" disabled={save.isPending}>
          {t("Save Changes")}
        </button>
      </form>
    </Card>
  );
}

function PasswordModal({ onClose, onDone }: { onClose: () => void; onDone: () => void }) {
  const t = useT();
  const [current, setCurrent] = useState("");
  const [next, setNext] = useState("");
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState<string | null>(null);
  const change = useMutation({
    mutationFn: async () => {
      const { error, response } = await api.POST("/api/v1/accounts/me/password", {
        body: { current_password: current, password: next, password_confirmation: confirm },
      });
      if (!response.ok) throw new ApiFailure(errorMessage(error), error);
    },
    onSuccess: onDone,
    onError: (e: Error) => {
      // The API prefixes the field name; Elixir's flash does not.
      if (e.message === "Current password is incorrect") setError(t("Current password is incorrect"));
      else if (e.message.includes("does not match new password")) setError(t("does not match new password"));
      else setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred"));
    },
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!current || !next || !confirm) setError(t("can't be blank"));
    else if (next.length < 8) setError(t("must be at least 8 characters"));
    else if (next !== confirm) setError(t("does not match new password"));
    else {
      setError(null);
      change.mutate();
    }
  };
  return (
    <div className="modal modal-open" role="dialog" aria-modal="true" aria-labelledby="password-modal-title">
      <div className="modal-box">
        <h3 id="password-modal-title" className="mb-4 text-lg font-bold">
          {t("Change Password")}
        </h3>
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
              value={current}
              onChange={(e) => setCurrent(e.target.value)}
            />
          </label>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("New Password")}</span>
            <input
              type="password"
              required
              autoComplete="new-password"
              className="input input-bordered w-full"
              value={next}
              onChange={(e) => setNext(e.target.value)}
            />
          </label>
          <label className="form-control w-full">
            <span className="label-text mb-1 block">{t("Confirm New Password")}</span>
            <input
              type="password"
              required
              autoComplete="new-password"
              className="input input-bordered w-full"
              value={confirm}
              onChange={(e) => setConfirm(e.target.value)}
            />
          </label>
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("Cancel")}
            </button>
            <button type="submit" className="btn btn-primary" disabled={change.isPending}>
              {t("Update Password")}
            </button>
          </div>
        </form>
      </div>
      <div className="modal-backdrop bg-black/50" onClick={onClose} />
    </div>
  );
}

export function ProfilePage() {
  const t = useT();
  const me = useMe();
  const bootstrap = useBootstrap();
  const queryClient = useQueryClient();
  const [flash, setFlash] = useState<Flash | null>(null);
  const [passwordOpen, setPasswordOpen] = useState(false);

  const savePrefs = useMutation({
    mutationFn: async (delta: Prefs) => {
      const { data, error } = await api.PATCH("/api/v1/accounts/me/preferences", { body: delta });
      if (error || !data) throw new Error(errorMessage(error) ?? "failed", { cause: error });
      return data as Prefs;
    },
  });

  useEffect(() => {
    document.title = `${t("Profile & Preferences")} · Mydia`;
  }, [t]);

  const user = me.data;
  if (!user) return null;
  const prefs: Prefs = user.preferences;

  /** Saves a preference delta; on success caches the merged map (which re-applies theme and locale). */
  const save = (delta: Prefs, failure: string, after?: (merged: Prefs) => void) => {
    savePrefs.mutate(delta, {
      onSuccess: (merged) => {
        queryClient.setQueryData<User | null>(meQuery.queryKey, (u) => (u ? { ...u, preferences: merged } : u));
        after?.(merged);
      },
      onError: () => setFlash({ kind: "error", text: failure }),
    });
  };

  const mode = str(prefs.theme, "system");
  const light = str(prefs.light_theme, "mydia-light");
  const dark = str(prefs.dark_theme, "mydia-dark");
  const radius = str(prefs.radius, "theme");
  const language = str(prefs.interface_language, "auto");
  const zone = str(prefs.time_zone, "");
  const locale = getUiLocale(language, bootstrap.data?.default_locale);
  const themeFailure = t("Could not save your theme");
  const timeFailure = t("Could not save your date and time settings");
  const hasPassword = user.auth_type !== "oidc";
  const authType = { local: t("Local"), both: t("Local + SSO"), oidc: t("OpenID Connect (SSO)") }[user.auth_type];
  const initial = (user.display_name || user.username || user.email || "U").charAt(0).toUpperCase();

  return (
    <div className="mx-auto max-w-6xl space-y-6">
      <div>
        <h1 className="text-3xl font-bold">{t("Profile & Preferences")}</h1>
        <p className="text-base-content/70">{t("Manage your account and customize your experience")}</p>
      </div>

      {flash && (
        <div role={flash.kind === "error" ? "alert" : "status"} className={`alert ${flash.kind === "error" ? "alert-error" : "alert-success"}`}>
          <span>{flash.text}</span>
          <button type="button" className="btn btn-ghost btn-xs" aria-label={t("Close")} onClick={() => setFlash(null)}>
            ×
          </button>
        </div>
      )}

      <div className="grid grid-cols-1 gap-6 lg:grid-cols-3">
        <div className="min-w-0 lg:col-span-1">
          <Card title={t("Account Info")}>
            <div className="mb-4 flex justify-center">
              <div className="avatar placeholder">
                <div className="h-24 w-24 rounded-full bg-primary text-primary-content">
                  {user.avatar_url ? (
                    <img src={user.avatar_url} alt={t("Avatar")} className="rounded-full" />
                  ) : (
                    <span className="text-3xl">{initial}</span>
                  )}
                </div>
              </div>
            </div>
            <dl className="space-y-3">
              {(
                [
                  [t("Username"), user.username || "-"],
                  [t("Email"), user.email || "-"],
                  [t("Role"), user.role],
                  [t("Authentication"), authType],
                  [
                    t("Last Login"),
                    user.last_login_at ? formatDateTime(new Date(user.last_login_at), prefs, locale) : t("Never"),
                  ],
                ] as const
              ).map(([label, value]) => (
                <div key={label}>
                  <dt className="text-xs uppercase tracking-wide text-base-content/50">{label}</dt>
                  <dd>
                    <p className={`font-medium${label === t("Role") ? " capitalize" : ""}`}>{value}</p>
                  </dd>
                </div>
              ))}
            </dl>
          </Card>
        </div>

        <div className="min-w-0 space-y-6 lg:col-span-2">
          <ProfileForm key={`${user.display_name}|${user.avatar_url}`} me={user} onFlash={setFlash} />

          <Card title={t("Appearance")}>
            <div className="form-control w-full">
              <span className="label-text mb-1 font-medium">{t("Theme")}</span>
              <Hint>
                {t(
                  "Choose how Mydia looks. System follows your device, using your light theme by day and your dark theme by night.",
                )}
              </Hint>
              <Segmented
                name="theme_mode"
                label={t("Theme")}
                value={mode}
                options={[
                  { value: "system", label: t("System") },
                  { value: "light", label: t("Light") },
                  { value: "dark", label: t("Dark") },
                ]}
                onChange={(v) => save({ theme: v }, themeFailure)}
              />
              <ThemeGallery
                title={t("Light theme")}
                slot="light"
                themes={LIGHT_THEMES}
                selected={light}
                inUse={mode === "light"}
                onPick={(id) => save({ light_theme: id }, themeFailure)}
              />
              <ThemeGallery
                title={t("Dark theme")}
                slot="dark"
                themes={DARK_THEMES}
                selected={dark}
                inUse={mode === "dark"}
                onPick={(id) => save({ dark_theme: id }, themeFailure)}
              />
            </div>

            <div className="form-control mt-6 w-full">
              <span className="label-text mb-1 font-medium">{t("Corners")}</span>
              <Hint>{t("How round cards, buttons and inputs are. Theme keeps each theme's own corners.")}</Hint>
              <Segmented
                name="theme_radius"
                label={t("Corners")}
                value={radius}
                options={[
                  { value: "theme", label: t("Theme") },
                  { value: "sharp", label: t("Sharp") },
                  { value: "soft", label: t("Soft") },
                  { value: "round", label: t("Round") },
                ]}
                onChange={(v) => save({ radius: v }, themeFailure)}
              />
            </div>

            <div className="form-control mt-6 w-full">
              <span className="label-text mb-1 font-medium">{t("Language")}</span>
              <label>
                <span className="label-text mb-1 block">{t("Interface language")}</span>
                <select
                  className="select select-bordered w-full sm:w-auto"
                  value={language}
                  onChange={(e) =>
                    save({ interface_language: e.target.value }, t("Could not save your language"), (merged) => {
                      const code = resolveLocale({
                        preference: str(merged.interface_language, "auto"),
                        browser: navigator.languages,
                        instanceDefault: bootstrap.data?.default_locale ?? "en",
                      });
                      void setLocale(code);
                      document.documentElement.lang = code.replace("_", "-");
                    })
                  }
                >
                  <option value="auto">{t("Automatic (browser language)")}</option>
                  {LANGUAGES.map(([code, name]) => (
                    <option key={code} value={code}>
                      {name}
                    </option>
                  ))}
                </select>
              </label>
            </div>

            <div className="form-control mt-6 w-full">
              <span className="label-text mb-1 font-medium">{t("Date & time")}</span>
              <Hint>
                {t("Times across Mydia are shown in this zone. The server default comes from the %{tz} setting.", {
                  tz: "TZ",
                })}
              </Hint>
              <label>
                <span className="label-text mb-1 block">{t("Time zone")}</span>
                <select
                  className="select select-bordered w-full sm:w-auto"
                  value={zone}
                  onChange={(e) => save({ time_zone: e.target.value === "" ? null : e.target.value }, timeFailure)}
                >
                  <option value="">{t("Server default (%{zone})", { zone: "UTC" })}</option>
                  {timeZones(zone).map((z) => (
                    <option key={z} value={z}>
                      {z}
                    </option>
                  ))}
                </select>
              </label>
              <div className="mt-4">
                <Segmented
                  name="clock_format"
                  label={t("Clock")}
                  value={str(prefs.clock_format, "auto")}
                  options={[
                    { value: "auto", label: t("Auto (%{format})", { format: autoClock(locale) }) },
                    { value: "12", label: t("12-hour") },
                    { value: "24", label: t("24-hour") },
                  ]}
                  onChange={(v) => save({ clock_format: v }, timeFailure)}
                />
              </div>
              <div className="mt-4">
                <Segmented
                  name="week_start"
                  label={t("Week starts on")}
                  value={str(prefs.week_start, "auto")}
                  options={[
                    { value: "auto", label: t("Auto") },
                    { value: "monday", label: t.pt("weekday", "Monday") },
                    { value: "sunday", label: t.pt("weekday", "Sunday") },
                  ]}
                  onChange={(v) => save({ week_start: v }, timeFailure)}
                />
              </div>
              <p className="mt-3 text-sm text-base-content/60">
                {t("Now:")} {formatDateTime(new Date(), prefs, locale)}
              </p>
            </div>

            <div className="divider my-2" />
            <div className="form-control w-full">
              <span className="label-text mb-1 font-medium">{t("Player")}</span>
              <Hint>
                {t(
                  "Takes the player shortcuts out of the sidebar, the mobile dock and the dashboard. Play buttons on movies and episodes keep working, and the player itself stays available if you open it directly.",
                )}
              </Hint>
              <label className="flex items-center gap-3">
                <input
                  type="checkbox"
                  className="toggle toggle-primary"
                  checked={prefs.hide_player === true}
                  onChange={(e) =>
                    save({ hide_player: e.target.checked }, t("Failed to update the player setting"))
                  }
                />
                <span>{t("Hide the player")}</span>
              </label>
            </div>
          </Card>

          <Card title={t("Security")}>
            {hasPassword ? (
              <>
                <p className="mb-4 text-base-content/70">{t("Change your password to keep your account secure.")}</p>
                <div>
                  <button type="button" className="btn btn-outline" onClick={() => setPasswordOpen(true)}>
                    {t("Change Password")}
                  </button>
                </div>
              </>
            ) : (
              <div className="alert">
                <span>
                  {t("Your account is managed through your SSO provider. Password changes are not available.")}
                </span>
              </div>
            )}
            <PasskeysSection hasPassword={hasPassword} onFlash={setFlash} />
            <TwoFactorSection user={user} hasPassword={hasPassword} onFlash={setFlash} />
            <OidcSection
              user={user}
              oidcEnabled={bootstrap.data?.oidc_enabled === true}
              onFlash={setFlash}
            />
          </Card>

          <AddDefaultsCard prefs={prefs} save={(delta, failure) => save(delta, failure)} />
        </div>
      </div>

      {passwordOpen && (
        <PasswordModal
          onClose={() => setPasswordOpen(false)}
          onDone={() => {
            setPasswordOpen(false);
            setFlash({ kind: "info", text: t("Password changed successfully") });
          }}
        />
      )}
    </div>
  );
}

function getUiLocale(preference: string, instanceDefault: string | undefined): string {
  return resolveLocale({
    preference,
    browser: typeof navigator !== "undefined" ? navigator.languages : [],
    instanceDefault: instanceDefault ?? "en",
  });
}

/** What `auto` resolves to for a locale: its own default hour cycle. */
function autoClock(locale: string): string {
  const hour12 = new Intl.DateTimeFormat(locale.replace("_", "-"), { hour: "numeric" }).resolvedOptions().hour12;
  return hour12 ? "12-hour" : "24-hour";
}
