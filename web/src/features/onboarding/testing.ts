import { BOOTSTRAP, type Call, renderApp, stubApi, user } from "../../test/app";

/** `GET /api/v1/quality/guide` of a server nobody answered the guide on. */
export const GUIDE = {
  answers: null,
  profile: null,
  default_profile_name: "Any",
  titles_with_other_profile: 0,
  size_limits: [{ resolution: "1080p", size: "small", movie_max_mb: 5120, episode_max_mb: 2048 }],
};

type Options = {
  role?: Parameters<typeof user>[0];
  /** Preferences over the defaults; `onboarding` starts as `pending`. */
  prefs?: Record<string, unknown>;
  playerEnabled?: boolean;
  /** Whether the quality guide, and with it its step, is out of the way. */
  qualityAnswered?: boolean;
  remoteAccess?: boolean;
  extra?: Parameters<typeof stubApi>[0];
};

export const CLAIM = {
  code: "ABCD1234",
  expires_at: new Date(Date.now() + 300_000).toISOString(),
  qr: { node_addr: "node", claim_code: "ABCD1234" },
  relay_registered: true,
};

/** A server whose preferences, and libraries once added, stay changed. */
export function stubServer({
  role = "admin",
  prefs = {},
  playerEnabled = true,
  qualityAnswered = true,
  remoteAccess = true,
  extra = {},
}: Options = {}) {
  const me = user(role);
  let stored: Record<string, unknown> = {
    interface_language: "auto",
    theme: "system",
    onboarding: "pending",
    ...prefs,
  };
  const libraries: Record<string, unknown>[] = [];
  return stubApi({
    "GET /api/v1/accounts/bootstrap": { body: BOOTSTRAP },
    "GET /api/v1/accounts/me": () => ({ body: { ...me, preferences: stored } }),
    "PATCH /api/v1/accounts/me/preferences": (call: Call) => {
      stored = { ...stored, ...(call.body as object) };
      return { body: stored };
    },
    "GET /api/v1/health": { body: { status: "ok", version: "0.1.0" } },
    "GET /api/v1/shell/flags": {
      body: { player_enabled: playerEnabled, import_lists_enabled: true },
    },
    "GET /api/v1/quality/guide": {
      body: {
        ...GUIDE,
        answers: qualityAnswered
          ? {
              resolution: "1080p",
              size: "balanced",
              codec: "any",
              hdr: "sdr",
              audio: "any",
              upgrades: "target",
            }
          : null,
      },
    },
    "GET /api/v1/settings/library-paths": () => ({ body: libraries }),
    "POST /api/v1/settings/library-paths": (call: Call) => {
      const row = { id: `lib-${libraries.length}`, ...(call.body as object) };
      libraries.push(row);
      return { status: 201, body: row };
    },
    "GET /api/v1/remote-access/status": {
      body: {
        connected_peers: 0,
        enabled: remoteAccess,
        relay_connected: remoteAccess,
        remote_access_enabled: remoteAccess,
      },
    },
    "POST /api/v1/remote-access/claims": { status: 201, body: CLAIM },
    ...extra,
  });
}

/** The bodies sent to `method path`, in order. */
export const sent = (calls: Call[], method: string, path: string) =>
  calls.filter((c) => c.method === method && c.path === path).map((c) => c.body);
export const savedPrefs = (calls: Call[]) =>
  sent(calls, "PATCH", "/api/v1/accounts/me/preferences");

export const openWelcome = (step?: string) =>
  renderApp(step ? `/welcome?step=${step}` : "/welcome");
