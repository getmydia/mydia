import type { t as T } from "../../i18n";

/**
 * The sign-in error codes the API (`error.code`) and the browser routes
 * (`?error=<code>`) use, as Elixir's flash texts. `invalid_request` (a
 * cross-site form post) and `internal` read as Elixir's generic failure.
 */
export function authErrorMessage(t: typeof T, code: string | undefined | null): string | null {
  switch (code) {
    case undefined:
    case null:
    case "":
      return null;
    case "invalid_credentials":
      return t("Invalid username or password");
    case "rate_limited":
      return t("Too many login attempts. Please try again later.");
    case "local_auth_disabled":
      return t("Local authentication is disabled");
    case "sign_in_expired":
      return t("Sign-in expired, please try again");
    case "invalid_code":
      return t("Invalid code");
    case "passkey_unavailable":
      return t("Sign in with your passkey is not available yet; use a recovery code");
    case "invalid_token":
      return t("Invalid or expired authentication token");
    default:
      return t("Authentication failed. Please try again.");
  }
}

/** The `{"error": {"code"}}` of a kernel error body, if any. */
export function errorCode(error: unknown): string | undefined {
  const inner = (error as { error?: unknown } | undefined)?.error;
  if (inner && typeof inner === "object" && "code" in inner) return String(inner.code);
  return undefined;
}

/** The `{"error": {"message"}}` of a kernel error body, if any. */
export function errorMessage(error: unknown): string | undefined {
  const inner = (error as { error?: unknown } | undefined)?.error;
  if (inner && typeof inner === "object" && "message" in inner) return String(inner.message);
  return undefined;
}
