import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useSearch } from "@tanstack/react-router";
import { type FormEvent, type ReactNode, useEffect, useState } from "react";
import { api } from "../../api/client";
import { meQuery, type User, useBootstrap, useMe } from "../../app/auth";
import { useShellFlags } from "../../app/navData";
import type { CustomTheme } from "../../app/theme";
import { useTimePrefs } from "../../app/timeDisplay";
import { resolveLocale, setLocale, useT } from "../../i18n";
import { AddDefaultsCard } from "./AddDefaultsCard";
import { AppLink, Field, HeroIcon, SelectField } from "./kit";
import { authErrorMessage, errorMessage } from "./messages";
import { OidcSection, PasskeysSection } from "./ProfilePasskeys";
import { TwoFactorSection } from "./ProfileTwoFactor";
import { zoneGroups } from "./timeZones";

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

/**
 * `Mydia.Locale.available/0` native names with their translation completion, as
 * Elixir's `language_label/1` writes them ("Español · 86%"; English is plain).
 */
// SIMPLIFIED(accounts): the completion percentages are those of the baseline
// commit's gettext catalogs; the API does not report them, so they are fixed
// here. A full port serves `Mydia.Locale.available/0` with its completion.
export const LANGUAGES: [string, string][] = [
  ["en", "English"],
  ["es", "Español · 86%"],
  ["pt_BR", "Português (Brasil) · 86%"],
  ["sr", "Српски · 100%"],
  ["cnr", "Crnogorski · 100%"],
];

const str = (v: unknown, fallback: string) => (typeof v === "string" && v !== "" ? v : fallback);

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

function Card({
  title,
  icon,
  id,
  children,
}: {
  title: string;
  icon?: string;
  id?: string;
  children: ReactNode;
}) {
  return (
    <div id={id} className="card bg-base-100 shadow-sm">
      <div className="card-body">
        <h2 className="card-title text-lg mb-4">
          {icon && (
            <>
              <HeroIcon name={icon} className="w-5 h-5" />{" "}
            </>
          )}
          {title}
        </h2>
        {children}
      </div>
    </div>
  );
}

function Hint({ children }: { children: ReactNode }) {
  return <p className="text-sm text-base-content/60 mb-3">{children}</p>;
}

/** `MydiaWeb.SegmentedControl`: a join of buttons, one `aria-pressed`. */
function Segmented({
  id,
  label,
  value,
  options,
  onChange,
}: {
  id: string;
  label: string;
  value: string;
  options: { value: string; label: string; icon?: string }[];
  onChange: (value: string) => void;
}) {
  return (
    // biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity)
    <div
      id={id}
      className="join join-vertical w-full sm:join-horizontal sm:w-auto"
      role="group"
      aria-label={label}
    >
      {options.map((o) => {
        const selected = o.value === value;
        return (
          <button
            key={o.value}
            type="button"
            className={`btn join-item gap-1.5 ${selected ? "btn-primary" : "border-base-content/20 dark:hover:bg-base-300"}`}
            aria-pressed={selected}
            onClick={() => onChange(o.value)}
          >
            {o.icon && <HeroIcon name={o.icon} className="w-4 h-4" />}
            {o.label}
          </button>
        );
      })}
    </div>
  );
}

/** `radius_picker/1`: each preset's `--radius-box` drawn as a corner glyph. */
const RADII = [
  ["theme", null],
  ["sharp", "0.25rem"],
  ["soft", "0.5rem"],
  ["round", "0.75rem"],
] as const;

function RadiusPicker({ selected, onPick }: { selected: string; onPick: (id: string) => void }) {
  const t = useT();
  const labels: Record<string, string> = {
    theme: t("Theme"),
    sharp: t("Sharp"),
    soft: t("Soft"),
    round: t("Round"),
  };
  return (
    <div
      id="theme-radius-picker"
      className="join join-vertical w-full sm:join-horizontal sm:w-auto"
      role="radiogroup"
      aria-label={t("Corners")}
    >
      {RADII.map(([value, corner]) => (
        <label key={value} className={`btn join-item${value === selected ? " btn-primary" : ""}`}>
          <input
            id={`theme-radius-${value}`}
            type="radio"
            name="theme_radius"
            value={value}
            checked={value === selected}
            onChange={() => onPick(value)}
            className="sr-only"
          />
          {corner === null ? (
            <HeroIcon name="swatch" className="size-4" />
          ) : (
            <span
              className="inline-block size-4 border-t-2 border-l-2 border-current"
              style={{ borderTopLeftRadius: corner }}
              aria-hidden="true"
            />
          )}
          {labels[value]}
        </label>
      ))}
    </div>
  );
}

function ThemeGallery({
  id,
  title,
  slot,
  themes,
  selected,
  inUse,
  onPick,
}: {
  id: string;
  title: string;
  slot: "light" | "dark";
  themes: readonly (readonly [string, string])[];
  selected: string;
  inUse: boolean;
  onPick: (id: string) => void;
}) {
  const t = useT();
  return (
    <fieldset id={id} className="mt-6">
      <legend className="mb-3 flex items-center gap-2 text-sm font-medium">
        {title}
        {inUse && (
          <span data-role="in-use" className="badge badge-primary badge-sm">
            {t("In use")}
          </span>
        )}
      </legend>
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4">
        {themes.map(([themeId, label]) => (
          <label key={themeId} id={`${id}-${themeId}`} className="group cursor-pointer">
            <input
              type="radio"
              name={`${slot}_theme`}
              value={themeId}
              checked={themeId === selected}
              onChange={() => onPick(themeId)}
              className="peer sr-only"
            />
            <div className="rounded-box ring-offset-2 ring-offset-base-100 transition duration-150 group-hover:-translate-y-0.5 peer-checked:ring-2 peer-checked:ring-primary peer-focus-visible:ring-2 peer-focus-visible:ring-base-content/40">
              <div
                data-theme={themeId}
                className="rounded-box border border-base-300 bg-base-200 p-2 text-base-content"
              >
                <div className="flex gap-2">
                  <div className="aspect-[2/3] w-8 shrink-0 rounded bg-base-300" />
                  <div className="flex-1 space-y-1.5">
                    <div className="h-2 w-3/4 rounded bg-base-content/70" />
                    <div className="h-2 w-1/2 rounded bg-base-content/30" />
                    <div className="flex gap-1 pt-0.5">
                      <span className="h-2 w-3 rounded-full bg-info" />
                      <span className="h-2 w-3 rounded-full bg-success" />
                      <span className="h-2 w-3 rounded-full bg-warning" />
                      <span className="h-2 w-3 rounded-full bg-error" />
                    </div>
                    <div className="h-3 w-10 rounded bg-primary" />
                  </div>
                </div>
              </div>
            </div>
            <span className="mt-2 flex items-center gap-1 text-sm">
              {themeId === selected && (
                <HeroIcon name="check-circle-mini" className="size-4 text-primary" />
              )}
              {label}
            </span>
          </label>
        ))}
      </div>
    </fieldset>
  );
}

/** Elixir shows only an external avatar URL in the field; an uploaded `/generated/avatars/` one stays out of it. */
const GENERATED_AVATAR = "/generated/avatars/";
const externalAvatarUrl = (url: string | null | undefined) =>
  url && !url.startsWith(GENERATED_AVATAR) ? url : "";

const AVATAR_TYPES = [".jpg", ".jpeg", ".png", ".webp", ".gif"];
const MAX_AVATAR_BYTES = 5_000_000;

/** Why a picked file cannot be uploaded (`upload_error_to_string/1`), or null. */
function avatarProblem(t: ReturnType<typeof useT>, file: File): string | null {
  if (!AVATAR_TYPES.some((ext) => file.name.toLowerCase().endsWith(ext))) {
    return t("Unacceptable file type. Please upload a JPG, PNG, WebP, or GIF.");
  }
  return file.size > MAX_AVATAR_BYTES ? t("Image is too large (maximum 5MB)") : null;
}

/** The picked image before it is saved, with its problem if it has one. */
function StagedAvatar({
  file,
  problem,
  onCancel,
}: {
  file: File;
  problem: string | null;
  onCancel: () => void;
}) {
  const t = useT();
  const [src, setSrc] = useState<string | null>(null);
  useEffect(() => {
    const url = URL.createObjectURL(file);
    setSrc(url);
    return () => URL.revokeObjectURL(url);
  }, [file]);
  return (
    <div className="flex items-center gap-4 p-3 bg-base-200 rounded-lg">
      <div className="avatar">
        <div className="w-16 h-16 rounded-full overflow-hidden bg-base-300">
          {src && <img src={src} alt="" className="w-full h-full object-cover" />}
        </div>
      </div>
      <div className="flex-1 min-w-0">
        <p className="text-sm font-medium truncate">{file.name}</p>
        <p className="text-xs text-base-content/60">{t("%{size} bytes", { size: file.size })}</p>
        {problem && (
          <div role="alert" className="text-xs text-error mt-1">
            {problem}
          </div>
        )}
      </div>
      <button
        type="button"
        className="btn btn-ghost btn-xs btn-circle"
        title={t("Cancel upload")}
        aria-label={t("Cancel upload")}
        onClick={onCancel}
      >
        <HeroIcon name="x-mark" className="w-4 h-4" />
      </button>
    </div>
  );
}

async function patchProfile(body: { display_name?: string; avatar_url?: string }): Promise<User> {
  const { data, error } = await api.PATCH("/api/v1/accounts/me", { body });
  if (error || !data) {
    throw new ApiFailure(errorMessage(error), error);
  }
  return data;
}

async function uploadAvatar(file: File): Promise<User> {
  const { data, error } = await api.PUT("/api/v1/accounts/me/avatar", {
    // The schema types a binary body as a string; the serializer sends the file itself.
    body: file as unknown as string,
    bodySerializer: (body) => body,
    headers: { "Content-Type": "application/octet-stream" },
  });
  if (error || !data) {
    throw new ApiFailure(errorMessage(error), error);
  }
  return data;
}

function ProfileForm({ me, onFlash }: { me: User; onFlash: (f: Flash) => void }) {
  const t = useT();
  const queryClient = useQueryClient();
  const [displayName, setDisplayName] = useState(me.display_name ?? "");
  const [avatarUrl, setAvatarUrl] = useState(externalAvatarUrl(me.avatar_url));
  const [staged, setStaged] = useState<File | null>(null);
  const [picker, setPicker] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const problem = staged && avatarProblem(t, staged);
  const unstage = () => {
    setStaged(null);
    // A new key empties the file input, so the same file can be picked again.
    setPicker((n) => n + 1);
  };
  const saved = (user: User, text: string) => {
    queryClient.setQueryData(meQuery.queryKey, user);
    setError(null);
    unstage();
    onFlash({ kind: "info", text });
  };
  const failed = (e: Error) =>
    setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred"));
  const update = useMutation({
    mutationFn: async (avatar: string) => {
      const user = await patchProfile({ display_name: displayName.trim(), avatar_url: avatar });
      // An uploaded image wins over the URL field, and is stored only once the rest is valid.
      return staged ? uploadAvatar(staged) : user;
    },
    onSuccess: (user) => saved(user, t("Profile updated successfully")),
    onError: failed,
  });
  const remove = useMutation({
    mutationFn: () => patchProfile({ avatar_url: "" }),
    onSuccess: (user) => saved(user, t("Avatar removed")),
    onError: failed,
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (problem) {
      return;
    }
    const typed = avatarUrl.trim();
    // A blank field keeps an uploaded avatar, as Elixir's `validate_profile` does.
    update.mutate(
      typed === "" && me.avatar_url?.startsWith(GENERATED_AVATAR) ? me.avatar_url : typed,
    );
  };
  return (
    <Card title={t("Edit Profile")} icon="user">
      <form id="profile-form" onSubmit={submit} className="space-y-4">
        <Field
          type="text"
          name="user[display_name]"
          id="profile-form_display_name"
          label={t("Display Name")}
          placeholder={t("Your display name")}
          value={displayName}
          onChange={(e) => setDisplayName(e.target.value)}
        />
        <div className="form-control">
          {/** biome-ignore lint/a11y/noLabelWithoutControl: mirrors Elixir markup (UI parity) */}
          <label className="label">
            <span className="label-text font-medium">{t("Avatar Image")}</span>
          </label>
          <div className="space-y-3">
            {staged && <StagedAvatar file={staged} problem={problem} onCancel={unstage} />}
            <div className="flex items-center gap-2">
              <input
                key={picker}
                type="file"
                name="avatar"
                aria-label={t("Avatar Image")}
                accept={AVATAR_TYPES.join(",")}
                onChange={(e) => setStaged(e.target.files?.[0] ?? null)}
                className="file-input file-input-bordered file-input-primary w-full"
              />
              {me.avatar_url && (
                <button
                  type="button"
                  id="remove-avatar-btn"
                  className="btn btn-outline btn-error shrink-0"
                  disabled={remove.isPending}
                  onClick={() => remove.mutate()}
                >
                  <HeroIcon name="trash" className="w-4 h-4" /> {t("Remove Avatar")}
                </button>
              )}
            </div>
          </div>
        </div>
        <div className="divider text-xs text-base-content/50">{t("OR PROVIDE AN IMAGE URL")}</div>
        <Field
          type="text"
          name="user[avatar_url]"
          id="profile-form_avatar_url"
          label={t("Avatar URL")}
          placeholder={t("https://example.com/avatar.jpg")}
          value={avatarUrl}
          onChange={(e) => setAvatarUrl(e.target.value)}
        />
        {error && (
          <p role="alert" className="text-sm text-error">
            {error}
          </p>
        )}
        <div className="flex justify-end pt-2">
          <button type="submit" className="btn btn-primary" disabled={update.isPending}>
            <HeroIcon name="check" className="w-4 h-4" /> {t("Save Changes")}
          </button>
        </div>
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
      if (!response.ok) {
        throw new ApiFailure(errorMessage(error), error);
      }
    },
    onSuccess: onDone,
    onError: (e: Error) => {
      // The API prefixes the field name; Elixir's flash does not.
      if (e.message === "Current password is incorrect") {
        setError(t("Current password is incorrect"));
      } else if (e.message.includes("does not match new password")) {
        setError(t("does not match new password"));
      } else {
        setError(e instanceof ApiFailure && e.message ? e.message : t("An error occurred"));
      }
    },
  });
  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!current || !next || !confirm) {
      setError(t("can't be blank"));
    } else if (next.length < 8) {
      setError(t("must be at least 8 characters"));
    } else if (next !== confirm) {
      setError(t("does not match new password"));
    } else {
      setError(null);
      change.mutate();
    }
  };
  return (
    <div
      id="password-modal"
      className="modal modal-open"
      role="dialog"
      aria-modal="true"
      aria-labelledby="password-modal-title"
    >
      <div className="modal-box">
        <button
          type="button"
          className="btn btn-sm btn-circle btn-ghost absolute right-2 top-2"
          aria-label={t("Close")}
          onClick={onClose}
        >
          <HeroIcon name="x-mark" className="w-4 h-4" />
        </button>
        <h3 id="password-modal-title" className="font-bold text-lg mb-4">
          {t("Change Password")}
        </h3>
        {error && (
          <div role="alert" className="alert alert-error mb-4">
            <HeroIcon name="exclamation-circle" className="w-5 h-5" />
            <span>{error}</span>
          </div>
        )}
        <form id="password-form" onSubmit={submit} noValidate className="space-y-4">
          <Field
            type="password"
            name="password[current_password]"
            label={t("Current Password")}
            required
            autoComplete="current-password"
            value={current}
            onChange={(e) => setCurrent(e.target.value)}
          />
          <Field
            type="password"
            name="password[new_password]"
            label={t("New Password")}
            required
            autoComplete="new-password"
            value={next}
            onChange={(e) => setNext(e.target.value)}
          />
          <Field
            type="password"
            name="password[confirm_password]"
            label={t("Confirm New Password")}
            required
            autoComplete="new-password"
            value={confirm}
            onChange={(e) => setConfirm(e.target.value)}
          />
          <div className="modal-action">
            <button type="button" className="btn btn-ghost" onClick={onClose}>
              {t("Cancel")}
            </button>
            <button type="submit" className="btn btn-primary" disabled={change.isPending}>
              <HeroIcon name="check" className="w-4 h-4" /> {t("Update Password")}
            </button>
          </div>
        </form>
      </div>
      {/** biome-ignore lint/a11y/noStaticElementInteractions: mirrors Elixir markup (UI parity) */}
      {/** biome-ignore lint/a11y/useKeyWithClickEvents: mirrors Elixir markup (UI parity) */}
      <div className="modal-backdrop bg-black/50" onClick={onClose} />
    </div>
  );
}

export function ProfilePage() {
  const t = useT();
  const me = useMe();
  const bootstrap = useBootstrap();
  const flags = useShellFlags();
  const queryClient = useQueryClient();
  // `?error=<code>` is the OIDC link/unlink routes' flash.
  const { error: errorParam } = useSearch({ strict: false }) as { error?: string };
  const redirectError = authErrorMessage(t, errorParam, "profile");
  const [flash, setFlash] = useState<Flash | null>(
    redirectError ? { kind: "error", text: redirectError } : null,
  );
  const [passwordOpen, setPasswordOpen] = useState(false);

  const savePrefs = useMutation({
    mutationFn: async (delta: Prefs) => {
      const { data, error } = await api.PATCH("/api/v1/accounts/me/preferences", { body: delta });
      if (error || !data) {
        throw new Error(errorMessage(error) ?? "failed", { cause: error });
      }
      return data as Prefs;
    },
  });

  useEffect(() => {
    document.title = `${t("Profile & Preferences")} · Mydia`;
  }, [t]);

  const timePrefs = useTimePrefs();
  const user = me.data;
  if (!user) {
    return null;
  }
  const prefs: Prefs = user.preferences;

  /** Saves a preference delta; on success caches the merged map (which re-applies theme and locale). */
  const save = (delta: Prefs, failure: string, after?: (merged: Prefs) => void) => {
    savePrefs.mutate(delta, {
      onSuccess: (merged) => {
        queryClient.setQueryData<User | null>(meQuery.queryKey, (u) =>
          u ? { ...u, preferences: merged } : u,
        );
        after?.(merged);
      },
      onError: () => setFlash({ kind: "error", text: failure }),
    });
  };

  const mode = str(prefs.theme, "system");
  const themesOf = (scheme: "light" | "dark") => [
    ...(scheme === "light" ? LIGHT_THEMES : DARK_THEMES),
    ...(bootstrap.data?.custom_themes ?? [])
      .filter((c: CustomTheme) => c.scheme === scheme)
      .map((c: CustomTheme) => [c.id, c.label] as const),
  ];
  const lightThemes = themesOf("light");
  const darkThemes = themesOf("dark");
  // A theme an admin deleted falls back to the default, as it does on screen.
  const chosen = (value: unknown, themes: typeof lightThemes, fallback: string) =>
    themes.some(([id]) => id === value) ? (value as string) : fallback;
  const light = chosen(prefs.light_theme, lightThemes, "mydia-light");
  const dark = chosen(prefs.dark_theme, darkThemes, "mydia-dark");
  const radius = str(prefs.radius, "theme");
  const language = str(prefs.interface_language, "auto");
  const zone = str(prefs.time_zone, "");
  const locale = getUiLocale(language, bootstrap.data?.default_locale);
  const themeFailure = t("Could not save your theme");
  const timeFailure = t("Could not save your date and time settings");
  const hasPassword = user.auth_type !== "oidc";
  const authType = { local: t("Local"), both: t("Local + SSO"), oidc: t("OpenID Connect (SSO)") }[
    user.auth_type
  ];
  const initial = (user.display_name || user.username || user.email || "U").charAt(0).toUpperCase();
  const serverZone = bootstrap.data?.instance_time_zone ?? "UTC";

  return (
    <div className="max-w-4xl mx-auto">
      <div className="flex flex-col md:flex-row md:items-center md:justify-between gap-4 mb-6">
        <div>
          <h1 className="text-3xl font-bold">{t("Profile & Preferences")}</h1>
          <p className="text-base-content/70 mt-1">
            {t("Manage your account and customize your experience")}
          </p>
        </div>
      </div>

      {flash && (
        <div
          role={flash.kind === "error" ? "alert" : "status"}
          className={`alert mb-6 ${flash.kind === "error" ? "alert-error" : "alert-success"}`}
        >
          <span>{flash.text}</span>
          <button
            type="button"
            className="btn btn-ghost btn-xs"
            aria-label={t("Close")}
            onClick={() => setFlash(null)}
          >
            ×
          </button>
        </div>
      )}

      <div className="grid gap-6 lg:grid-cols-3">
        <div className="lg:col-span-1 min-w-0">
          <div className="card bg-base-100 shadow-sm">
            <div className="card-body">
              <h2 className="card-title text-lg mb-4">{t("Account Info")}</h2>
              <div className="flex justify-center mb-4">
                <div className="avatar placeholder">
                  <div className="bg-primary text-primary-content rounded-full w-24 h-24">
                    {user.avatar_url ? (
                      <img src={user.avatar_url} alt={t("Avatar")} className="rounded-full" />
                    ) : (
                      <span className="text-3xl">{initial}</span>
                    )}
                  </div>
                </div>
              </div>
              <div className="space-y-3">
                {(
                  [
                    [t("Username"), user.username || "-", "font-medium"],
                    [t("Email"), user.email || "-", "font-medium"],
                    [t("Role"), user.role, "font-medium capitalize"],
                    [t("Authentication"), authType, "font-medium"],
                    [
                      t("Last Login"),
                      user.last_login_at
                        ? formatDateTime(new Date(user.last_login_at), timePrefs, locale)
                        : t("Never"),
                      "font-medium",
                    ],
                  ] as const
                ).map(([label, value, cls]) => (
                  <div key={label}>
                    <span className="text-xs text-base-content/50 uppercase tracking-wide">
                      {label}
                    </span>
                    <p
                      className={cls}
                      {...(label === t("Authentication")
                        ? { id: "auth-method", "data-method": user.auth_type }
                        : {})}
                    >
                      {value}
                    </p>
                  </div>
                ))}
              </div>
            </div>
          </div>
        </div>

        <div className="lg:col-span-2 space-y-6 min-w-0">
          <ProfileForm
            key={`${user.display_name}|${user.avatar_url}`}
            me={user}
            onFlash={setFlash}
          />

          <Card title={t("Appearance")} icon="paint-brush">
            <div className="form-control w-full">
              <label className="label max-sm:min-h-6" htmlFor="theme-picker">
                <span className="label-text font-medium">{t("Theme")}</span>
              </label>
              <Hint>
                {t(
                  "Choose how Mydia looks. System follows your device, using your light theme by day and your dark theme by night.",
                )}
              </Hint>
              <Segmented
                id="theme-picker"
                label={t("Theme")}
                value={mode}
                options={[
                  { value: "system", label: t("System"), icon: "computer-desktop" },
                  { value: "light", label: t("Light"), icon: "sun" },
                  { value: "dark", label: t("Dark"), icon: "moon" },
                ]}
                onChange={(v) => save({ theme: v }, themeFailure)}
              />
              <ThemeGallery
                id="light-theme-gallery"
                title={t("Light theme")}
                slot="light"
                themes={lightThemes}
                selected={light}
                inUse={mode === "light"}
                onPick={(id) => save({ light_theme: id }, themeFailure)}
              />
              <ThemeGallery
                id="dark-theme-gallery"
                title={t("Dark theme")}
                slot="dark"
                themes={darkThemes}
                selected={dark}
                inUse={mode === "dark"}
                onPick={(id) => save({ dark_theme: id }, themeFailure)}
              />
            </div>

            <div className="form-control w-full mt-6">
              <span className="label-text font-medium">{t("Corners")}</span>
              <Hint>
                {t(
                  "How round cards, buttons and inputs are. Theme keeps each theme's own corners.",
                )}
              </Hint>
              <RadiusPicker selected={radius} onPick={(v) => save({ radius: v }, themeFailure)} />
            </div>

            <div className="form-control w-full mt-6" id="interface-language-settings">
              <span id="interface-language-title" className="label-text font-medium">
                {t("Language")}
              </span>
              <Hint>
                {t(
                  "Automatic follows your browser. Percentages show how much of Mydia is translated; the rest stays in English.",
                )}
              </Hint>
              <form id="interface-language-form" onSubmit={(e) => e.preventDefault()}>
                <SelectField
                  id="interface-language-select"
                  name="interface_language"
                  label={t("Interface language")}
                  value={language}
                  options={[
                    [t("Automatic (browser language)"), "auto"],
                    ...LANGUAGES.map(([c, n]) => [n, c] as const),
                  ]}
                  onChange={(e) =>
                    save(
                      { interface_language: e.target.value },
                      t("Could not save your language"),
                      (merged) => {
                        const code = resolveLocale({
                          preference: str(merged.interface_language, "auto"),
                          browser: navigator.languages,
                          instanceDefault: bootstrap.data?.default_locale ?? "en",
                        });
                        void setLocale(code);
                        document.documentElement.lang = code.replace("_", "-");
                      },
                    )
                  }
                />
              </form>
            </div>

            <div className="form-control w-full mt-6" id="time-display-settings">
              <span className="label-text font-medium">{t("Date & time")}</span>
              <Hint>
                {t(
                  "Times across Mydia are shown in this zone. The server default comes from the %{tz} setting.",
                  {
                    tz: "TZ",
                  },
                )}
              </Hint>
              <form id="time-display-form" onSubmit={(e) => e.preventDefault()}>
                <SelectField
                  id="time-zone-select"
                  name="time_zone"
                  label={t("Time zone")}
                  value={zone}
                  prompt={t("Server default (%{zone})", { zone: serverZone })}
                  onChange={(e) =>
                    save({ time_zone: e.target.value === "" ? null : e.target.value }, timeFailure)
                  }
                >
                  {zoneGroups().map((group) => (
                    <optgroup key={group.region} label={group.region}>
                      {group.zones.map((z) => (
                        <option key={z.value} value={z.value}>
                          {z.label}
                        </option>
                      ))}
                    </optgroup>
                  ))}
                </SelectField>
              </form>
              <div className="mt-4">
                <Segmented
                  id="clock-format-picker"
                  label={t("Clock")}
                  value={str(prefs.clock_format, "auto")}
                  options={[
                    {
                      value: "auto",
                      label: t("Auto (%{format})", { format: autoClock(locale, t) }),
                    },
                    { value: "12", label: t("12-hour") },
                    { value: "24", label: t("24-hour") },
                  ]}
                  onChange={(v) => save({ clock_format: v }, timeFailure)}
                />
              </div>
              <div className="mt-4">
                <Segmented
                  id="week-start-picker"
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
              <p id="time-display-preview" className="text-sm text-base-content/60 mt-3">
                {t("Now:")} {formatDateTime(new Date(), timePrefs, locale)}
              </p>
            </div>

            {flags.player_enabled && (
              <>
                <div className="divider my-2" />

                <div className="form-control w-full">
                  <span className="label-text font-medium">{t("Player")}</span>
                  <Hint>
                    {t(
                      "Takes the player shortcuts out of the sidebar, the mobile dock and the dashboard. Play buttons on movies and episodes keep working, and the player itself stays available if you open it directly.",
                    )}
                  </Hint>
                  <div className="fieldset mb-2">
                    <label>
                      <span className="label">
                        <input
                          type="checkbox"
                          id="hide-player-toggle"
                          name="hide_player"
                          value="true"
                          className="toggle toggle-primary"
                          checked={prefs.hide_player === true}
                          onChange={(e) =>
                            save(
                              { hide_player: e.target.checked },
                              t("Failed to update the player setting"),
                            )
                          }
                        />
                        {t("Hide the player")}
                      </span>
                    </label>
                  </div>
                </div>
              </>
            )}
          </Card>

          <AddDefaultsCard prefs={prefs} save={(delta, failure) => save(delta, failure)} />

          <Card title={t("Security")} icon="shield-check">
            {hasPassword ? (
              <>
                <p className="text-base-content/70 mb-4">
                  {t("Change your password to keep your account secure.")}
                </p>
                <button
                  type="button"
                  id="change-password-btn"
                  className="btn btn-outline"
                  onClick={() => setPasswordOpen(true)}
                >
                  <HeroIcon name="key" className="w-4 h-4" /> {t("Change Password")}
                </button>
                <TwoFactorSection user={user} onFlash={setFlash} />
                <PasskeysSection hasPassword={hasPassword} onFlash={setFlash} />
              </>
            ) : (
              <div className="alert">
                <HeroIcon name="information-circle" className="w-5 h-5" />
                <span>
                  {t(
                    "Your account is managed through your SSO provider. Password changes are not available.",
                  )}
                </span>
              </div>
            )}
            <OidcSection
              user={user}
              oidcEnabled={bootstrap.data?.oidc_enabled === true}
              localEnabled={bootstrap.data?.local_enabled !== false}
              onFlash={setFlash}
            />
          </Card>

          <Card title={t("Integrations")} icon="puzzle-piece">
            <p className="text-base-content/70 mb-4">
              {t("Connect third-party plugins to sync your watch history.")}
            </p>
            <AppLink to="/integrations" id="integrations-link" className="btn btn-outline">
              <HeroIcon name="arrow-top-right-on-square" className="w-4 h-4" />{" "}
              {t("Manage Integrations")}
            </AppLink>
          </Card>

          <Card title={t("Devices")} icon="device-phone-mobile">
            <p className="text-base-content/70 mb-4">
              {t("Connect a player to your account, or download one for your device.")}
            </p>
            <AppLink to="/devices" id="devices-link" className="btn btn-outline">
              <HeroIcon name="arrow-top-right-on-square" className="w-4 h-4" />{" "}
              {t("Manage Devices")}
            </AppLink>
          </Card>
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
function autoClock(locale: string, t: (msgid: string) => string): string {
  const hour12 = new Intl.DateTimeFormat(locale.replace("_", "-"), {
    hour: "numeric",
  }).resolvedOptions().hour12;
  return hour12 ? t("12-hour") : t("24-hour");
}
