# User Management

Mydia includes a built-in multi-user system with role-based access control.

## User Roles

Mydia has four roles, ranked. Each one can do everything the role below it can,
with one deliberate exception noted below.

| Role | Can do |
|------|--------|
| **Admin** | Everything. The only role that reaches `/admin`: configuration, indexers, download clients, libraries, users, jobs, and approving or rejecting requests. |
| **User** | Browse the library, and add, edit, or delete media. Cannot reach any admin page. |
| **Read Only** | Browse the library. Cannot add, edit, or delete anything. |
| **Guest** | Browse the library, and submit requests for an admin to approve. |

New users default to **Guest**. An account created by an SSO sign-in can get
another role from your identity provider's claims, or from `OIDC_DEFAULT_ROLE`:
see [SSO / OIDC](sso-oidc.md#role-assignment).

!!! note "Only guests can submit requests"
    The request flow is not additive. Guests can submit a request and nobody
    else can, admins included, because a user or admin is expected to add the
    media directly rather than ask for it. So a Read Only
    user can neither add media nor request it.

## First User Setup

When you first access Mydia:

1. You're guided through creating the initial admin user
2. Choose to set a custom password or generate a secure random one
3. After creation, you're automatically logged in
4. A guided setup asks for your theme, your first library folders if there are
   none yet, your country and what Home shows, and offers to connect a player

## Local Authentication

By default, Mydia uses local username/password authentication.

### Configuration

```bash
LOCAL_AUTH_ENABLED=true
```

### Creating Users

Admins can create users through the Admin UI:

1. Navigate to **Admin > System > Users**
2. Click **Create Local User**
3. Enter a username
4. Select a role: Guest, Read Only, User, or Admin
5. Either set a password or let Mydia generate a random one
6. Save

The form does not ask for an email address. An account can still have one: SSO
usually supplies it, and the command line accepts one.

The first time someone signs in, Mydia walks them through choosing a theme, their
country and what Home shows, and connecting the player. Guests also read how
requests work. They can skip any of it, and open it again from **Profile**.

A new account starts with the time zone, clock and first day of the week of the
oldest admin account. Everyone can change their own under **Profile**, and later
changes by the admin do not affect existing accounts.

The command line creates accounts too, and asks for the password:

```bash
mydia-cli user add <username> --role guest
mydia-cli user add <email> <username> --role guest   # with an email
```

You can change an existing user's role later from the same page, using the edit
icon on their row. Mydia will not demote the only remaining admin: promote
someone else to admin first. If an instance ends up with no admin anyway,
restarting Mydia promotes the oldest local account back to admin, or you can
pick the account from the command line:

```bash
mydia-cli user set-role <username> admin
```

### Forgotten Passwords

An admin can set a new password for anyone from **Admin > System > Users** (the
key icon on their row).

If the only admin is locked out, reset the password from the command line. Mydia
can keep running. It asks for the new password, which needs at least 8
characters:

```bash
docker exec -it mydia mydia-cli user reset-password <username>
```

Replace `mydia` after `-it` with your container's name if it differs. If you do
not remember the username, `docker exec mydia mydia-cli user list --role=admin`
lists the admins.

Without Docker, run `mydia user reset-password <username>` as the account that
runs the server, from the same working directory and with the same environment
variables and `--config` or `--data-dir` options, so that it opens the same
database.

On NixOS, run `sudo mydia-cli user reset-password <username>`. It takes the
database from the module's options and does not read a systemd
`EnvironmentFile`. If you set the database there, move it to the
`services.mydia.database` options first, with the password in a file named by
`passwordFile`: a password in any other option ends up in the Nix store, which
every local user can read.

This does not turn off [two-factor authentication](#two-factor-authentication).
Accounts that only sign in through SSO have no password in Mydia: reset it with
your identity provider.

### Two-Factor Authentication

Local users can require a code from an authenticator app (Aegis, 2FAS,
1Password and similar) every time they sign in with their password.

1. Open **Profile** and choose **Set up two-factor authentication**
2. Scan the QR code, or type the key shown under it into the app
3. Enter the 6-digit code the app shows to turn it on
4. Save the 10 recovery codes. Each one signs you in once if you lose your
   authenticator, and they are not shown again. **New recovery codes** on the
   same card replaces the whole set.

Once it is on, both the web sign-in and the Mydia Player's direct-server
sign-in ask for a code after the password. Pairing a device with a claim code
or QR code does not, because it starts from a session that is already signed in.

Update the Mydia Player before turning this on: older player versions cannot
complete the code step and show a generic sign-in error.

If someone loses both their authenticator and their recovery codes, an admin can
turn two-factor authentication off for them from **Admin > System > Users** (the
shield icon on their row). With no other admin available, use the command line:

```bash
mydia-cli user reset-2fa <username>
```

The authenticator secret is encrypted with a key derived from `SECRET_KEY`.
Changing `SECRET_KEY` stops authenticator codes from working; recovery
codes keep working, and the user can set two-factor authentication up again.

SSO users do not see this option. Their identity provider handles second factors.

### Passkeys

A passkey lets you sign in with your fingerprint, face, or device PIN
instead of typing a password. Add one from **Profile → Security →
Passkeys**. Mydia asks for your current password first.

Once you have a passkey you can:

- **Sign in without a password.** Click **Sign in with a passkey** on the
  login page, or pick the passkey your browser offers in the username field.
- **Use it as your second factor.** Signing in with your password now also
  asks for your passkey (or your authenticator app code, if you set one up).

Things to know:

- **Passkeys need HTTPS.** Browsers only allow them on a secure address
  (`https://`, or `http://localhost`), and never on a bare IP address such
  as `https://192.168.1.10`. If you reach Mydia over plain HTTP on your
  network, put it behind a reverse proxy with a certificate first (see
  [Reverse proxy](reverse-proxy.md)).
- **A passkey works at one address.** A passkey added at
  `mydia.example.com` is not offered at `mydia.home.lan`. Add one at each
  address you use.
- **The player app still uses your password.** If your only second factor is
  a passkey, the player cannot sign in: set up an authenticator app (TOTP)
  as well.
- **Lost your passkey?** An admin can reset two-factor authentication from
  **Admin > System > Users**, or run `mydia-cli user reset-2fa <username>`. This
  removes the authenticator app and every passkey for that account.


Mydia also supports single sign-on via OpenID Connect (OIDC), including auto-promotion of the first OIDC user to admin. See [SSO/OIDC Configuration](sso-oidc.md) for supported providers, setup, and role assignment.

## Request System

Guest users can request media:

1. **Guest searches** for a movie or TV show
2. **Guest clicks Request** on the search result
3. **The request lands in the admin queue** as pending
4. **Admin reviews** and approves or rejects
5. **If approved**, the admin chooses the library, quality profile and
   monitoring for the item, and media is added to the library. If the title
   is already in the library, the request is linked to that existing item
   instead and no search is queued. Otherwise a search starts immediately
   unless the admin turns off **Search on Add**.
6. **The guest sees the outcome** on their own requests page. Until they open it,
   **My Requests** shows how many requests were approved or rejected since last time

!!! warning "There are no emails or push notifications"
    Mydia does not email or push anything about requests: both sides see a count
    in the sidebar when they open Mydia. Admins see how many requests are waiting
    beside **Administration**, and guests see how many were decided beside
    **My Requests**.

### Managing Requests

Admins can view and manage requests:

1. Navigate to **Admin > Administration > Requests**
2. View pending requests
3. Approve or reject each request
4. Approving opens a dialog for the root folder, quality profile, monitoring,
   season monitoring (series only) and whether to search immediately. The
   fields are prefilled from your own add defaults, so approving with no
   changes is still two clicks, as long as at least one library path is
   already configured. Without one, the root folder field has nothing to
   offer and approval is blocked until a library path is added under
   **Admin > Configuration > Library**.
5. A rejection requires a reason, which the requester can see

## Disabling Authentication

!!! danger "Security Warning"
    Disabling authentication is not recommended for production deployments.

For local/testing environments, you can disable local auth when using OIDC:

```bash
LOCAL_AUTH_ENABLED=false
OIDC_ENABLED=true
```

`OIDC_ENABLED=true` also needs `OIDC_ISSUER` (or `OIDC_DISCOVERY_DOCUMENT_URI`),
`OIDC_CLIENT_ID` and `OIDC_CLIENT_SECRET`, and Mydia does not start without them. It does not start
with both kinds of sign-in off either.

## Next Steps

- [Adding Media](add-media.md) - How guests search for media to request
- [SSO/OIDC](sso-oidc.md) - Detailed OIDC configuration
- [Environment Variables](../reference/environment-variables.md) - All auth options
