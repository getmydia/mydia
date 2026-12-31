# SSO/OIDC Configuration

Mydia supports OpenID Connect (OIDC) for single sign-on integration.

## Supported Providers

Mydia works with any OIDC-compliant provider:

- Keycloak
- Authelia
- Auth0
- Okta
- Azure AD
- Google
- And more...

## Configuration

### Environment Variables

```bash
OIDC_ENABLED=true
OIDC_ISSUER=https://your-provider
OIDC_CLIENT_ID=mydia
OIDC_CLIENT_SECRET=your-client-secret
OIDC_REDIRECT_URI=http://localhost:4000/auth/oidc/callback
OIDC_SCOPES=openid profile email
```

The issuer must match the `issuer` value in the provider's
`/.well-known/openid-configuration` exactly, trailing slash included. Mydia does
not start with `OIDC_ENABLED=true` when the client ID, the client secret, or both
the issuer and `OIDC_DISCOVERY_DOCUMENT_URI` are missing.

### Variable Reference

Every OIDC variable is listed in [Environment variables](../reference/environment-variables.md#authentication).

## Provider Setup

### Minimal Configuration

Mydia uses standard OAuth2 authentication. Configure your provider with:

1. **Client ID** - Unique identifier for Mydia
2. **Client Secret** - Secret key for authentication
3. **Redirect URI** - `https://your-mydia-host/auth/oidc/callback`

No need to configure:

- Token endpoint auth methods
- Response modes
- JWT-based authentication
- PAR settings

### Keycloak Example

1. Create a new client in your realm
2. Set client protocol to `openid-connect`
3. Set access type to `confidential`
4. Add redirect URI: `https://mydia.example.com/auth/oidc/callback`
5. Copy client ID and secret

```bash
OIDC_ISSUER=https://keycloak.example.com/realms/myrealm
OIDC_CLIENT_ID=mydia
OIDC_CLIENT_SECRET=your-client-secret
```

### Authelia Example

1. Add client configuration to Authelia:

```yaml
identity_providers:
  oidc:
    clients:
      - client_id: mydia
        client_secret: your-client-secret
        redirect_uris:
          - https://mydia.example.com/auth/oidc/callback
        scopes:
          - openid
          - profile
          - email
```

2. Configure Mydia:

```bash
OIDC_ISSUER=https://authelia.example.com
OIDC_CLIENT_ID=mydia
OIDC_CLIENT_SECRET=your-client-secret
```

### Auth0 Example

1. Create a new Regular Web Application
2. Configure allowed callback URLs
3. Copy domain, client ID, and secret

```bash
OIDC_ISSUER=https://your-tenant.auth0.com/
OIDC_CLIENT_ID=your-client-id
OIDC_CLIENT_SECRET=your-client-secret
```

Keep the trailing slash: Auth0's issuer has one.

### Google Example

1. Create OAuth 2.0 credentials in Google Cloud Console
2. Add authorized redirect URIs
3. Copy client ID and secret

```bash
OIDC_ISSUER=https://accounts.google.com
OIDC_CLIENT_ID=your-client-id.apps.googleusercontent.com
OIDC_CLIENT_SECRET=your-client-secret
```

## User Management

### First User Promotion

If no admin exists yet, the first user to sign in with SSO becomes an admin.
Everyone after that gets a role as described below.

### Role Assignment

Mydia picks a role when an SSO sign-in creates an account. It reads the
`roles` and `groups` claims from your identity provider's userinfo response and
takes the first match:

| Claim | Role |
|-------|------|
| `roles` contains `admin`, or `groups` contains `administrators` | Admin |
| `roles` contains `user`, or `groups` contains `users` | User |
| `roles` contains `readonly`, or `groups` contains `readers` | Read Only |
| none of the above | `OIDC_DEFAULT_ROLE` |

`OIDC_DEFAULT_ROLE` is `guest` unless you set it. It accepts `guest`,
`readonly` or `user`, and can also be changed under **Admin > System >
Settings**, under Authentication. It does not accept `admin`, because that would make every
account at your identity provider a Mydia admin. Grant admin through a claim
instead.

Many providers only send `groups` when you request the scope, for example
`OIDC_SCOPES="openid profile email groups"`.

The role is set once, when the account is created. Later sign-ins leave it
alone, so a change in your identity provider, or in `OIDC_DEFAULT_ROLE`, does
not affect existing accounts. To change an existing user's role, use the edit
icon on their row in **Admin > System > Users**.

### Combining with Local Auth

You can use both local and OIDC authentication:

```bash
LOCAL_AUTH_ENABLED=true
OIDC_ENABLED=true
```

Users see options for both on the login page.

### Disabling Local Auth

For OIDC-only authentication:

```bash
LOCAL_AUTH_ENABLED=false
OIDC_ENABLED=true
```

!!! warning
    Ensure OIDC is working before disabling local auth to avoid lockout.

## Linking existing local accounts

A user who already has a local account can attach SSO to it from
**Profile → Security → Link SSO account**. They sign in at the identity
provider once, and from then on either sign-in method opens the same account.
They can unlink again from the same place, as long as the account still has a
password or a passkey.

To link accounts automatically instead, set `OIDC_LINK_BY_EMAIL=true`. On a
user's first SSO sign-in, Mydia then attaches the SSO identity to the local
account with the same email address, but only when the identity provider sends
`email_verified: true`. Enable this only if you trust your identity provider
to verify email addresses: anyone who can get an unverified address marked
verified there can take over the matching Mydia account.

Without either, an SSO sign-in whose email matches a local account is refused
with a message pointing the user to the Profile page.

!!! note "Local accounts usually have no email"
    Mydia does not ask for an email when an account is created, so there is
    nothing for `OIDC_LINK_BY_EMAIL` to match on those accounts. Signing in with
    SSO then creates a second, separate account. To keep the existing one, sign
    in with its password first and use **Link SSO account** from Profile.

## Scopes

Default scopes:

```bash
OIDC_SCOPES=openid profile email
```

Required scopes:

- `openid` - Required for OIDC
- `profile` - User profile information
- `email` - User email address

## Redirect URI

If you do not set one, Mydia derives the redirect URI from `URL_HOST` (or
its deprecated name `PHX_HOST`), always with https on the default port:

```
https://{URL_HOST}/auth/oidc/callback
```

`URL_SCHEME` and `PORT` do not enter into it: the scheme is always `https`.

!!! warning "Serving Mydia over plain http breaks OIDC login"
    If your install is reachable at `http://mydia.example.com`, the auto-computed
    redirect URI is still `https://mydia.example.com/auth/oidc/callback`. Your
    provider will either reject it as an unregistered redirect URI or bounce the
    browser to an https address that nothing is listening on. Either way, login
    fails, and the error surfaces at the provider rather than in Mydia's logs,
    which makes it easy to misdiagnose.

    Fix it by setting the redirect URI explicitly to match how you actually serve
    Mydia:

    ```bash
    OIDC_REDIRECT_URI=http://mydia.example.com/auth/oidc/callback
    ```

    Register the same value with your identity provider. Putting Mydia behind a
    proxy that terminates TLS is the better answer where you have the choice.

If Mydia is [connected to Tailscale itself](tailscale.md#connect-mydia-itself-experimental),
a sign-in at its `https://` Tailscale address returns to that address, whatever the
value here. A sign-in at its `http://` or IP address uses the value here.
Register `https://<Tailscale name>/auth/oidc/callback` with your provider as well.

Set it explicitly with:

```bash
OIDC_REDIRECT_URI=https://mydia.example.com/auth/oidc/callback
```

## Troubleshooting

### Login Fails

1. Check discovery document URI is accessible, and that its `issuer` is exactly
   your `OIDC_ISSUER`. A mismatch logs `OIDC discovery issuer mismatch` with both
   values
2. Verify client ID and secret
3. Check redirect URI matches provider configuration
4. Review application logs for errors

### User Not Created

1. Ensure required scopes are granted
2. Check whether a local account already uses the same email address; see
   [Linking existing local accounts](#linking-existing-local-accounts)
3. Review application logs

### Session Issues

1. Check cookie settings
2. Verify HTTPS configuration
3. Check `URL_HOST` (or its deprecated name `PHX_HOST`) matches your domain

## Testing

Verify the setup end to end before you rely on it:

1. Start Mydia and check the logs. On boot it logs `OIDC sign-in is configured`
   with the issuer, client ID and redirect URI it will use. Confirm the redirect
   URI matches what you registered with your provider.
2. Log out, then use the OIDC button on the login page. A successful round trip
   lands you back on the dashboard with your provider account.
3. Check **Admin > System > Users**. A first-time OIDC login creates the user. If no admin
   account exists yet, that user is promoted to admin so an OIDC-only deployment
   is not left with nobody who can administer it.
4. Keep at least one working local admin account until you have confirmed OIDC
   login works. `LOCAL_AUTH_ENABLED=false` with a broken OIDC setup locks you out
   of the web interface entirely.

If you do lock yourself out, set `LOCAL_AUTH_ENABLED=true` and restart.
`mydia-cli user` inside the container can then create or reset a local account. See [User Management](manage-users.md).
