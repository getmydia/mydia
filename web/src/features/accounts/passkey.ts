// Browser side of passkeys: turns the server's JSON options into
// `navigator.credentials` calls and the resulting credentials back into JSON.
// Binary fields cross the wire as unpadded base64url, matching
// `Mydia.Accounts.WebAuthn` and the Elixir passkey hook.

export type CredentialDescriptor = {
  id: string;
  type: "public-key";
  transports?: AuthenticatorTransport[];
};

export type CreationOptions = {
  challenge: string;
  rp: { id: string; name: string };
  user: { id: string; name: string; displayName: string };
  pubKeyCredParams: { alg: number; type: "public-key" }[];
  timeout?: number;
  attestation?: AttestationConveyancePreference;
  authenticatorSelection?: AuthenticatorSelectionCriteria;
  excludeCredentials?: CredentialDescriptor[];
};

export type RequestOptions = {
  challenge: string;
  rpId?: string;
  timeout?: number;
  userVerification?: UserVerificationRequirement;
  allowCredentials?: CredentialDescriptor[];
};

export type CreatedCredential = {
  id: string;
  rawId: string | ArrayBuffer;
  type: string;
  response: {
    clientDataJSON: ArrayBuffer;
    attestationObject: ArrayBuffer;
    transports?: () => AuthenticatorTransport[];
    getTransports?: () => AuthenticatorTransport[];
  };
};

export type AssertedCredential = {
  id: string;
  rawId: string | ArrayBuffer;
  type: string;
  response: {
    authenticatorData: ArrayBuffer;
    clientDataJSON: ArrayBuffer;
    signature: ArrayBuffer;
    userHandle?: ArrayBuffer | null;
  };
};

export function bufferToBase64url(buffer: ArrayBuffer | Uint8Array): string {
  const bytes = buffer instanceof Uint8Array ? buffer : new Uint8Array(buffer);
  let binary = "";
  for (const byte of bytes) {
    binary += String.fromCharCode(byte);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function base64urlToBuffer(value: string): ArrayBuffer {
  const base = value.replace(/-/g, "+").replace(/_/g, "/");
  const padded = base + "=".repeat((4 - (base.length % 4)) % 4);
  const binary = atob(padded);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes.buffer;
}

const decodeDescriptors = (list: CredentialDescriptor[] | undefined) =>
  (list ?? []).map((descriptor) => ({ ...descriptor, id: base64urlToBuffer(descriptor.id) }));

export function decodeCreationOptions(raw: CreationOptions): PublicKeyCredentialCreationOptions {
  return {
    ...raw,
    challenge: base64urlToBuffer(raw.challenge),
    user: { ...raw.user, id: base64urlToBuffer(raw.user.id) },
    excludeCredentials: decodeDescriptors(raw.excludeCredentials),
  };
}

export function decodeRequestOptions(raw: RequestOptions): PublicKeyCredentialRequestOptions {
  return {
    ...raw,
    challenge: base64urlToBuffer(raw.challenge),
    allowCredentials: decodeDescriptors(raw.allowCredentials),
  };
}

export function encodeRegistration(credential: CreatedCredential) {
  const response = credential.response;
  const transports = typeof response.getTransports === "function" ? response.getTransports() : [];
  return {
    id: credential.id,
    rawId:
      typeof credential.rawId === "string" ? credential.rawId : bufferToBase64url(credential.rawId),
    type: credential.type,
    response: {
      attestationObject: bufferToBase64url(response.attestationObject),
      clientDataJSON: bufferToBase64url(response.clientDataJSON),
      transports,
    },
    clientExtensionResults: {},
  };
}

export function encodeAssertion(credential: AssertedCredential) {
  const response = credential.response;
  return {
    id: credential.id,
    rawId:
      typeof credential.rawId === "string" ? credential.rawId : bufferToBase64url(credential.rawId),
    type: credential.type,
    response: {
      authenticatorData: bufferToBase64url(response.authenticatorData),
      clientDataJSON: bufferToBase64url(response.clientDataJSON),
      signature: bufferToBase64url(response.signature),
      userHandle: response.userHandle ? bufferToBase64url(response.userHandle) : null,
    },
  };
}

/**
 * Whether passkeys can be used here: the browser has WebAuthn in a secure
 * context and the page is on a host name a relying party id can be (Elixir's
 * `PasskeySession.relying_party/1`: never an IP address, and plain http only
 * for localhost).
 */
export function passkeysSupported(): boolean {
  if (
    typeof window === "undefined" ||
    !window.isSecureContext ||
    !("PublicKeyCredential" in window) ||
    typeof navigator === "undefined" ||
    !navigator.credentials
  ) {
    return false;
  }
  const host = window.location.hostname.toLowerCase();
  if (
    host === "" ||
    /^\d+\.\d+\.\d+\.\d+$/.test(host) ||
    host.includes(":") ||
    host.startsWith("[")
  ) {
    return false;
  }
  return true;
}

const BROWSERS = [
  [/Edg\//, "Edge"],
  [/Firefox\//, "Firefox"],
  [/Chrome\//, "Chrome"],
  [/Safari\//, "Safari"],
] as const;

const PLATFORMS = [
  [/iPhone|iPad|iPod/, "iOS"],
  [/Android/, "Android"],
  [/Mac OS X|Macintosh/, "macOS"],
  [/Windows/, "Windows"],
  [/CrOS/, "ChromeOS"],
  [/Linux/, "Linux"],
] as const;

/** The name a new passkey is stored under; the user can rename it. */
export function deviceName(userAgent: string): string {
  const match = (table: readonly (readonly [RegExp, string])[]) =>
    table.find(([pattern]) => pattern.test(userAgent))?.[1];
  const known = [match(BROWSERS), match(PLATFORMS)].filter(Boolean);
  return known.length > 0 ? `Passkey on ${known.join(", ")}` : "Passkey";
}

class PasskeyRequestError extends Error {}

export type PasskeyFailure = { reason: "cancelled" | "duplicate" | "failed" };

export function passkeyErrorReason(error: unknown): PasskeyFailure["reason"] {
  const name = (error as { name?: unknown } | undefined)?.name;
  if (name === "NotAllowedError" || name === "AbortError") {
    return "cancelled";
  }
  if (name === "InvalidStateError") {
    return "duplicate";
  }
  return "failed";
}

export function passkeyErrorMessage(t: (msgid: string) => string, error: unknown): string {
  if (error instanceof PasskeyRequestError) {
    return error.message || t("Passkey not recognised");
  }
  switch (passkeyErrorReason(error)) {
    case "cancelled":
      return t("The passkey request was cancelled or timed out.");
    case "duplicate":
      return t("This device already has a passkey for this account");
    default:
      return t("Passkey not recognised");
  }
}

// Deliberately not the generated `api` client: these are Elixir's browser
// routes (`/auth/passkey/*`, `/auth/login/totp/passkey*`), outside the slice's
// `/api/v1/accounts` OpenAPI prefix, answering `{error: "<message>"}` strings
// (`PasskeySession.json_error/3`) rather than the API error shape, and
// authenticated by cookies plus the login-CSRF origin guard (they never take
// `x-mydia-csrf`). The profile passkey endpoints under `/api/v1` do use `api`.
async function postJson<T>(path: string, body?: unknown): Promise<T> {
  const request = new Request(new URL(path, window.location.origin).toString(), {
    method: "POST",
    credentials: "same-origin",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body ?? {}),
  });
  const response = await fetch(request);
  const data = (await response.json().catch(() => ({}))) as { error?: unknown };
  if (!response.ok) {
    throw new PasskeyRequestError(typeof data.error === "string" ? data.error : "");
  }
  return data as T;
}

/**
 * Runs one assertion ceremony against the browser routes: options, the
 * browser's `navigator.credentials.get`, then verification. Returns the
 * server's `{redirect}` answer; the caller refreshes the signed-in user.
 */
export async function runPasskeyAssertion(
  optionsPath: string,
  verifyPath: string,
): Promise<{ redirect?: string }> {
  if (typeof navigator === "undefined" || !navigator.credentials?.get) {
    throw new Error("Passkeys are not supported in this browser");
  }
  const options = await postJson<{ publicKey: RequestOptions }>(optionsPath);
  const credential = (await navigator.credentials.get({
    publicKey: decodeRequestOptions(options.publicKey),
  })) as AssertedCredential | null;
  if (!credential) {
    throw new PasskeyRequestError("");
  }
  return postJson<{ redirect?: string }>(verifyPath, {
    credential: encodeAssertion(credential),
  });
}
