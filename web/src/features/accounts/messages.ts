import type { t as T } from "../../i18n";
import { serverText } from "../../i18n/serverMessages";

/**
 * The sign-in error codes the API (`error.code`) and the browser routes
 * (`?error=<code>`) use, as Elixir's flash texts. `invalid_request` (a
 * cross-site form post) and `internal` read as Elixir's generic failure.
 * `page` says where the message shows: `AuthController` words a lost
 * link/sign-in race differently on the login and profile pages.
 */
export function authErrorMessage(
  t: typeof T,
  code: string | undefined | null,
  page: "login" | "profile" = "login",
): string | null {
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
    case "invalid_token":
      return t("Invalid or expired authentication token");
    // OIDC (`AuthController`, `RuntimeUeberauth`): the flash for each
    // failure the browser routes report.
    case "oidc_not_configured":
      return t("OIDC authentication is not configured.");
    case "oidc_unavailable":
      return t("The identity provider did not respond in time. Please try again.");
    case "oidc_invalid_state":
      // `UeberauthOidcc.Error` describes it as "<message> (<message_key>)".
      return t("Authentication failed: %{errors}", {
        errors: "Cross-Site Request Forgery attack (csrf_attack)",
      });
    case "oidc_missing_code":
      return t("Authentication failed: %{errors}", {
        errors: "Query string does not contain field 'code' (code)",
      });
    case "oidc_invalid_subject":
      return t("Authentication failed: %{errors}", { errors: "Invalid subject (sub)" });
    case "oidc_email_taken":
      return t(
        "An account with this email already exists. Sign in with your password, then link SSO from your profile.",
      );
    case "oidc_identity_taken":
      return t("This SSO account is already linked to another Mydia account.");
    case "oidc_already_linked":
      return page === "profile"
        ? t("Your account is already linked to an SSO account.")
        : t("This account was linked to SSO by another sign-in. Please try again.");
    case "oidc_link_expired":
      return t("Linking expired. Please try again.");
    case "oidc_local_auth_disabled":
      return t("Local sign-in is disabled on this server, so SSO cannot be unlinked.");
    case "oidc_no_local_credential":
      return t("Your sign-in is managed by your SSO provider, so it cannot be unlinked.");
    case "invalid":
      return page === "profile"
        ? t("SSO could not be unlinked. Please try again.")
        : t("Authentication failed. Please try again.");
    case "oidc_not_linked":
      return null;
    default:
      return t("Authentication failed. Please try again.");
  }
}

export function roleLabel(t: typeof T, role: string): string {
  switch (role) {
    case "admin":
      return t("Admin");
    case "user":
      return t("User");
    case "readonly":
      return t("Read Only");
    case "guest":
      return t("Guest");
    default:
      return role;
  }
}

/** The `{"error": {"code"}}` of a kernel error body, if any. */
export function errorCode(error: unknown): string | undefined {
  const inner = (error as { error?: unknown } | undefined)?.error;
  if (inner && typeof inner === "object" && "code" in inner) {
    return String(inner.code);
  }
  return undefined;
}

/** The `{"error": {"message"}}` of a kernel error body, if any. */
export function errorMessage(error: unknown): string | undefined {
  const inner = (error as { error?: unknown } | undefined)?.error;
  if (inner && typeof inner === "object" && "message" in inner) {
    return String(inner.message);
  }
  return undefined;
}

/**
 * A server's `<field> <message>` with the form's label for the field:
 * `remote_prefix can't be blank` as `Remote prefix: can't be blank`.
 */
export function labelledError(message: string, labels: Record<string, string>): string {
  for (const [field, label] of Object.entries(labels)) {
    if (message.startsWith(`${field} `)) {
      return `${label}: ${serverText(message.slice(field.length + 1))}`;
    }
  }
  return serverText(message);
}
