# Environment Variables Reference

Reference of the environment variables Mydia supports.

## Secret Keys

A new install needs no variables. Mydia creates its two secret keys on the first
start and saves them in `secrets.json` in its [data folder](#container-configuration)
(`/config` in the container), readable only by the user Mydia runs as.

| Variable | Description | Default |
|----------|-------------|---------|
| `SECRET_KEY` | Signs cookies, sign-in state and stream links, and encrypts two-factor secrets | Generated on the first start |
| `JWT_SECRET_KEY` | Signs access tokens | Generated on the first start |

Set them yourself if you keep secrets elsewhere. For each key:

1. A value you set, here or in the configuration file, is used. It needs at least 32
   characters (`openssl rand -base64 48` makes 64), and Mydia refuses to start with a
   shorter one. A blank value counts as unset.
2. Otherwise the key in `secrets.json` is used.
3. Otherwise a new install, one whose database has no users yet, gets a new key.
4. Otherwise Mydia refuses to start and names the missing key. A new `SECRET_KEY`
   would stop authenticator codes from working, and a new `JWT_SECRET_KEY` would
   sign everyone out. Restore `secrets.json` from
   [your backup](../how-to/backup-restore.md), or set the variable to its old value.

If you set the keys today, keep them set. Mydia does not copy them to
`secrets.json`.

Mydia 0.21 and earlier generate nothing and need both keys.
Before 1.0 these were `SECRET_KEY_BASE` and `GUARDIAN_SECRET_KEY`. See
[Deprecated Names](#deprecated-names).

## Container Configuration

| Variable | Description | Default |
|----------|-------------|---------|
| `PUID` | User ID for file permissions | `1000` |
| `PGID` | Group ID for file permissions | `1000` |
| `TZ` | Time zone for the container and the default display zone of the web UI, as an IANA name (e.g., `Europe/Rome`). Each user can override it under Profile, Appearance, Date & time. | `UTC` |
| `DATABASE_PATH` | Path to SQLite database file | `/config/mydia.db` |
| `MYDIA_CONFIG_FILE` | Path to the [YAML configuration file](configuration.md#3-yaml-configuration-file) | `/config/config.yml` |
| `MYDIA_DATA_DIR` | Folder for Mydia's own state: certificates, the P2P keypair, downloaded media tools. Outside a container it is `priv/data` on Linux, `~/Library/Application Support/mydia` on macOS and `%ProgramData%\mydia` on Windows | `/config` |

## Server Configuration

| Variable | Description | Default |
|----------|-------------|---------|
| `URL_HOST` | Public hostname for the application | `localhost` |
| `PORT` | HTTP server port (also used for URL generation) | `4000` |
| `HTTPS_PORT` | HTTPS server port (also used for URL generation) | `4443` |
| `ACME_DOMAIN` | Domain name to get a trusted HTTPS certificate for, from Let's Encrypt. Public port 443 has to reach `HTTPS_PORT`. Setting it accepts the certificate authority's terms. See [HTTPS With Your Own Domain](../how-to/https-certificate.md) | (unset) |
| `ACME_DIRECTORY_URL` | Another ACME certificate authority, or Let's Encrypt's staging service | Let's Encrypt |
| `MYDIA_TAILSCALE_ENABLED` | Experimental: connect the server to your Tailscale network, to open the web interface from anywhere. The same as **Connect Tailscale** under **Admin › System › Settings**, which also shows the link to approve the server. See [Use Mydia Over Tailscale](../how-to/tailscale.md#connect-mydia-itself-experimental) | `false` |
| `MYDIA_TAILSCALE_CONTROL_URL` | Another control server for that connection, such as Headscale | Tailscale's |
| `LISTEN_ADDRESS` | Address the HTTP and HTTPS servers listen on: `0.0.0.0` (every IPv4 address), `::` (IPv6 and IPv4) or one IPv4 address, such as `127.0.0.1`. Mydia refuses to start on anything else | `0.0.0.0` |
| `URL_SCHEME` | `http` or `https`: how browsers reach Mydia. `https` marks the session cookie `Secure`, so browsers then only send it over https. Leave it at `http` if you ever open Mydia over plain http | `http` |

`HOST` does not change the listening address. Use `LISTEN_ADDRESS`.

!!! warning "URL_SCHEME does not change the OIDC redirect URI"
    The OIDC redirect URI is always `https://{URL_HOST}/auth/oidc/callback`
    regardless of what you set here. If you serve Mydia over plain http, set
    `OIDC_REDIRECT_URI` explicitly. See
    [SSO / OIDC](../how-to/sso-oidc.md#redirect-uri).

### Port Configuration Notes

The `PORT` and `HTTPS_PORT` environment variables serve dual purposes:
1. **Server binding** - The ports on which the HTTP and HTTPS servers listen
2. **URL generation** - Used to generate direct access URLs (e.g., sslip.io URLs for remote access)

This simplifies configuration by eliminating the need for separate port variables for URL generation.

## Media Library

| Variable | Description | Default |
|----------|-------------|---------|
| `MOVIES_PATH` | Movies directory path, for example `/media/movies` | (unset) |
| `TV_PATH` | TV shows directory path, for example `/media/tv` | (unset) |
| `MOVIES_AUTO_ORGANIZE` | Rename and file movies into folders in the `MOVIES_PATH` library | `false` |
| `TV_AUTO_ORGANIZE` | The same for the `TV_PATH` library | `false` |
| `MONITOR_BY_DEFAULT` | Monitor movies and shows as they are added | `true` |
| `DEFAULT_SEASON_MONITORING` | Which seasons of a new show are monitored: `all`, `first` (first season), `first_episode`, `future` (only episodes that have not aired) or `none` | `all` |
| `TRASH_RETENTION_DAYS` | Days a file stays in the trash before it is deleted | `30` |
| `DATABASE_AUTO_REPAIR` | At startup, rescan the libraries when file records have lost their library | `true` |
| `DATABASE_AUTO_REPAIR_THRESHOLD` | How many such records it takes to start that rescan | `10` |

### Additional Library Paths

Configure additional libraries using numbered variables (`<N>` = 1, 2, 3, etc.):

| Variable Pattern | Description | Example |
|------------------|-------------|---------|
| `LIBRARY_PATH_<N>_PATH` | Directory path | `/media/anime` |
| `LIBRARY_PATH_<N>_NAME` | Display name shown in the UI. Defaults to the folder name. | `Kids Movies` |
| `LIBRARY_PATH_<N>_TYPE` | Library type | `mixed` |
| `LIBRARY_PATH_<N>_MONITORED` | Enable monitoring | `true` |
| `LIBRARY_PATH_<N>_SCAN_INTERVAL` | Automatic scan interval in seconds. Minimum 900. Omit for manual-only scanning. | `3600` |

**Library Types:** `movies`, `series`, or `mixed`

### S3 Storage Backends

Declare S3-compatible storage (AWS S3, MinIO, Cloudflare R2, and similar) with
numbered variables (`<N>` = 1, 2, 3, etc.). A library path refers to a backend by
name as `s3://<name>/<prefix>`.

| Variable Pattern | Description | Example |
|------------------|-------------|---------|
| `STORAGE_BACKEND_<N>_NAME` | Name used in `s3://<name>/` paths. Required. | `media` |
| `STORAGE_BACKEND_<N>_ENDPOINT` | Endpoint URL. Leave empty for AWS S3. | `http://minio:9000` |
| `STORAGE_BACKEND_<N>_REGION` | Region. Defaults to `us-east-1`. | `eu-west-1` |
| `STORAGE_BACKEND_<N>_BUCKET` | Bucket name. Required. | `library` |
| `STORAGE_BACKEND_<N>_ACCESS_KEY_ID` | Access key ID. Required. | `AKIDEXAMPLE` |
| `STORAGE_BACKEND_<N>_SECRET_ACCESS_KEY` | Secret access key. Required. | - |
| `STORAGE_BACKEND_<N>_PATH_STYLE` | Use path-style addressing. Defaults to `true`. | `true` |

## Authentication

| Variable | Description | Default |
|----------|-------------|---------|
| `LOCAL_AUTH_ENABLED` | Enable local username/password auth | `true` |
| `OIDC_ENABLED` | Declare OIDC/OpenID Connect in use. Mydia then refuses to start without the issuer, client ID and client secret. The SSO button appears whenever those three are set, even with `false` here, so unset them to turn SSO off | `false` |
| `OIDC_ISSUER` | OIDC issuer URL (e.g., `https://auth.example.com`) | - |
| `OIDC_CLIENT_ID` | OIDC client ID | - |
| `OIDC_CLIENT_SECRET` | OIDC client secret | - |
| `OIDC_REDIRECT_URI` | OIDC callback URL | Auto-computed |
| `OIDC_SCOPES` | Space-separated scope list | `openid profile email` |
| `OIDC_LINK_BY_EMAIL` | On first SSO sign-in, attach the SSO identity to the existing local account with the same email, if your identity provider marks that email as verified | `false` |
| `OIDC_DEFAULT_ROLE` | Role for an account created by its first SSO sign-in when the identity provider's roles or groups claims grant none: `guest`, `readonly` or `user`. `admin` is refused. See [SSO / OIDC](../how-to/sso-oidc.md#role-assignment) | `guest` |
| `LIBRARY_API_KEY` | Admin key for the [Library API](library-api.md), sent as the `x-api-key` header. Optional; unset means only database API keys work. Minimum 32 characters. Generate with `openssl rand -hex 32`. Remove it and restart to revoke. | (unset) |

!!! note "Legacy Variable"
    `OIDC_DISCOVERY_DOCUMENT_URI` is accepted as a legacy alias for `OIDC_ISSUER`. The issuer is extracted by stripping the `/.well-known/openid-configuration` suffix.

## Feature Flags

| Variable | Description | Default |
|----------|-------------|---------|
| `ENABLE_PLAYER` | Everything that serves the Mydia player: p2p remote access and pairing, streaming, offline downloads, intro and credits detection, and the player's pages and buttons | `true` |
| `ENABLE_CARDIGANN` | Enable native Cardigann indexer support. With `false`, library indexers are off whichever engine is chosen, and no engine is downloaded | `true` |
| `CARDIGANN_ENGINE` | Pins which engine runs Cardigann definitions, `builtin` or `prowlarr`, and locks the choice on the Indexers page. Unset, the choice is made there (default `builtin`). The Prowlarr-based engine (`prowlarr`) is experimental: it downloads about 26 MB on first use, and uses more memory; see [Cardigann Indexers](../how-to/cardigann-indexers.md#using-the-prowlarr-based-engine-experimental). Any other value runs the built-in engine | (unset) |
| `CARDIGANN_ENGINE_PATH` | When the Prowlarr-based engine is chosen (on the Indexers page or with `CARDIGANN_ENGINE=prowlarr`): path to its `.cwasm` file, for servers without internet access. It must be the file this version of Mydia needs; see [where to get it](../how-to/cardigann-indexers.md#without-internet-access-on-the-server). Replaces `CARDIGANN_WASM_PATH`, which is ignored | (unset) |
| `ENABLE_IMPORT_LISTS` | Enable import lists for syncing external lists (TMDB popular, trending and other lists) | `true` |
| `ENABLE_REMOTE_ACCESS` | P2P remote access for the player. Also a toggle under **Admin › System › Remote Access**; when the variable is set it wins and the toggle is locked | `true` |
| `IROH_RELAY_URL` | Your own iroh relay, used instead of Mydia's. Comma-separate several, in preference order; each must be an `https://` URL or startup stops. iroh's public relays stay in the list, and iroh picks whichever relay has the lowest latency. Also a field under **Admin › System › Remote Access**; when the variable is set it wins and the field is locked | (unset) |

`ENABLE_PLAYER=false` is for servers nobody plays from. Mydia then starts no p2p
node and no HTTPS listener on `HTTPS_PORT`, answers 404 on the player's routes,
and hides the player's pages, buttons and settings. Copied stream links, for VLC
and other players, keep working. It accepts `true`, `false`, `1` and `0`. Anything else logs an error
and turns the player off, so a typo cannot leave it running. It is read at
startup, so changing it takes a restart.

`ENABLE_PLAYBACK` is gone and has no effect.

## Import Lists

| Variable | Description | Default |
|----------|-------------|---------|
| `IMPORT_LISTS_ALLOW_PRIVATE_DESTINATIONS` | Allow a Custom URL import list to fetch from private, loopback or link-local addresses | `false` |

!!! warning "Only enable this for a list you host yourself"
    A Custom URL list is fetched by the Mydia server, not by your browser, so the
    URL can reach anything the server can reach: other containers, your router,
    a cloud metadata endpoint. Mydia refuses those destinations by default and
    revalidates every redirect hop.

    Set this to `true` only if you serve the list from your own LAN or container
    network, for example a JSON file on a NAS. It never relaxes the scheme
    allowlist, which is always limited to `http` and `https`.

## Built-in torrent client

Mydia ships with a torrent client (rqbit) that it runs itself. A new install
turns it on, when the `rqbit` binary is installed (the Docker image has it)
and no download client is configured yet, and it then stays on until you turn
it off. See [Download Clients](download-clients.md#built-in) for what it
does and how to set it up from Admin, Download Clients.

Every variable below is optional, because the same settings can be made in the
UI. A variable that is set **overrides** the UI: the field shows an ENV badge
and is read-only, and nothing from it is saved to the database. Remove the
variable (and recreate the container) to edit the field in the UI again. A
blank value counts as unset.

| Variable | Default | Description |
|----------|---------|-------------|
| `MYDIA_TORRENT_ENABLED` | auto | `true` or `false` (also `1`/`0`, `yes`/`no`, `on`/`off`, in any case) overrides the auto-enable rule and the UI. `true` turns it on even without `rqbit` on the `PATH`. `false` turns it off and clears the record that keeps a new install's client on. Any other value is ignored with a warning in the admin UI. |
| `MYDIA_TORRENT_DOWNLOAD_PATH` | `/data/downloads` | Where the built-in client writes downloads. Must be writable by the Mydia user. |
| `MYDIA_TORRENT_STATE_PATH` | `/config/rqbit` | Where the built-in client keeps its torrent state. Must be writable by the Mydia user. |
| `MYDIA_TORRENT_PORT` | `51413` | Peer listening port. With the VPN, forward this port at your provider or let it forward one (see below). A port you forward by hand at the provider must also be opened in the VPN's firewall: set `MYDIA_VPN_FIREWALL_VPN_INPUT_PORTS` to it (a comma-separated list of ports; any other value is ignored). |
| `MYDIA_TORRENT_API_PORT` | `3030` | Port of the built-in client's HTTP API on `127.0.0.1`. Change it when something else on the host uses 3030. |
| `MYDIA_TORRENT_MIN_FREE_SPACE_GB` | `5` | Free space, in GB, the built-in client keeps on the download volume. Grabs that would leave less are refused and downloads pause below it. `0` turns this off. |
| `MYDIA_TORRENT_PRIORITY` | `10` | The built-in client's priority among the download clients. Grabs go to the enabled client with the lowest number, and the built-in client wins a tie, so `1` makes it the default. |
| `MYDIA_TORRENT_SEED_RATIO` | unset | Seed each torrent until it reaches this share ratio (0 or more). Combined with the seed time, whichever comes first counts. A tracker's own minimum has to be met as well. |
| `MYDIA_TORRENT_SEED_TIME` | unset | Seed each torrent for at least this many minutes. |
| `MYDIA_TORRENT_SEED_GOAL_ACTION` | `pause` | What happens at the target: `pause` or `remove` (remove from the client once imported). Switching to `remove` also removes, with their files, imported torrents already in the client that are past the target, including ones resumed by hand. |
| `MYDIA_TORRENT_DOWNLOAD_LIMIT` | unlimited | Maximum download speed in KiB/s, a whole number from 16 to 4194303 (rqbit cannot move a 16 KiB block under a lower limit). Any other value is ignored with a warning in the admin UI. |
| `MYDIA_TORRENT_UPLOAD_LIMIT` | unlimited | Maximum upload speed in KiB/s, a whole number from 16 to 4194303 (rqbit cannot move a 16 KiB block under a lower limit). Any other value is ignored with a warning in the admin UI. |
| `MYDIA_TORRENT_THROUGH_VPN` | `true` | With the VPN up, `true` sends the built-in client's traffic through it. `false` keeps torrents on the direct connection while the VPN stays up for the proxy target below. |
| `MYDIA_VPN_SERVICE_PROVIDER` | unset | Sets the provider, for example `protonvpn` or `pia`, and turns the experimental VPN on. It reaches gluetun as `VPN_SERVICE_PROVIDER`. |
| `MYDIA_VPN_VPN_TYPE` | provider's first type | `openvpn` or `wireguard`. |
| `MYDIA_VPN_OPENVPN_USER`, `MYDIA_VPN_OPENVPN_PASSWORD` | unset | OpenVPN login. |
| `MYDIA_VPN_WIREGUARD_PRIVATE_KEY`, `MYDIA_VPN_WIREGUARD_ADDRESSES` | unset | WireGuard key and address. |
| `MYDIA_VPN_SERVER_COUNTRIES`, `MYDIA_VPN_SERVER_REGIONS`, `MYDIA_VPN_SERVER_CITIES`, `MYDIA_VPN_SERVER_HOSTNAMES` | unset | Where to connect, comma-separated. |
| `MYDIA_VPN_VPN_PORT_FORWARDING` | `off` | `on` asks the provider to forward a port. |
| `MYDIA_VPN_*` | unset | Any other [gluetun variable](https://github.com/qdm12/gluetun-wiki) with the `MYDIA_VPN_` prefix, for settings the UI does not have (a provider's client certificate, for example). The prefix is stripped, so `MYDIA_VPN_VPN_TYPE=wireguard` reaches gluetun as `VPN_TYPE=wireguard`. The admin panel lists the names of these under "Also set from environment", never their values. |

The VPN is **experimental**. It runs gluetun in a network namespace of its own
that tunnels the built-in client (unless `MYDIA_TORRENT_THROUGH_VPN=false`) and, if you choose
it as the proxy target, selected outbound requests. The rest of Mydia keeps its
normal network. The VPN has its own section in Admin, Settings (the **VPN**
row) and needs no built-in client. The `MYDIA_VPN_*` variables are unchanged. If the VPN is
configured and not verified, the engine stays stopped rather than download
outside the tunnel. Provider settings are in gluetun's wiki, under
[Providers](https://github.com/qdm12/gluetun-wiki/tree/main/setup/providers).

The container needs these for the VPN:

- `cap_add: [NET_ADMIN, SYS_ADMIN]`. `SYS_ADMIN` is what lets Mydia create the
  VPN's network namespace. Without it the VPN stays off, torrents that go
  through it are stopped, and Mydia shows a banner with the fix.
- `devices: ["/dev/net/tun:/dev/net/tun"]`

Docker's default seccomp and AppArmor profiles are enough, including the
AppArmor profile Ubuntu and Debian hosts enforce; no `privileged` or extra
security options are needed. The VPN does not touch the container's own network, so
`network_mode: host` works with it and keeps remote access's direct
connections. A bridge network works as well.

The built-in engine starts through a file-capability helper, so the container
must not run with `no-new-privileges`. If you drop all capabilities
(`cap_drop: ALL`) and set `PUID` or `PGID`, also add `SETFCAP`, which the container needs
to re-apply that helper's capability. Mydia must not run as root (`PUID=0`)
with the VPN. With `no-new-privileges`, a helper missing its capability, or
`PUID=0`, the VPN stays off with a banner naming the fix. With
`cap_drop: ALL`, also add `NET_BIND_SERVICE`: the VPN's DNS resolver listens
on port 53. Without it there is no named banner: the VPN never becomes
usable, because nothing inside it can resolve names, and
`/config/gluetun/gluetun.log` shows gluetun's DNS server failing to listen
on port 53.

The VPN listens on two loopback ports that Mydia reaches from outside its
namespace, plus the built-in client's API port (`MYDIA_TORRENT_API_PORT`,
3030) while torrents go through the VPN. Under `network_mode: host` these are
the host's loopback ports, so they must be free there. The defaults were
chosen to stay clear of common host services; set them only if something else
already uses them:

| Variable | Default | Description |
|----------|---------|-------------|
| `MYDIA_VPN_CONTROL_PORT` | `47800` | Port of gluetun's control server. |
| `MYDIA_VPN_PROXY_PORT` | `47801` | Port of gluetun's HTTP proxy, used by the proxy target. |

Mydia manages gluetun's control server, DNS, HTTP proxy and firewall settings
itself. Setting them with the `MYDIA_VPN_` prefix (including any
`MYDIA_VPN_FIREWALL*` or `MYDIA_VPN_HTTPPROXY*` variable, except
`MYDIA_VPN_FIREWALL_VPN_INPUT_PORTS`) is ignored and shown as a warning in the
admin UI. The HTTP proxy only accepts the credentials
Mydia generates at each start, so nothing else on the host can use it. The VPN
runs whether or not the built-in torrent client is enabled.
Mydia also limits gluetun's control server to the three read-only calls it
needs, so nothing in the Mydia process can change the VPN's settings through
it.

The tunnel interface defaults to `wg0` when `MYDIA_VPN_VPN_TYPE` is
`wireguard` and `tun0` otherwise, as gluetun names them;
`MYDIA_VPN_VPN_INTERFACE` overrides both.

Values reach gluetun unchanged, spaces included, so
`MYDIA_VPN_SERVER_CITIES=New York` works. A provider that is only whitespace
counts as unset and leaves the VPN off.

## Download Clients

Configure multiple clients using numbered variables (`<N>` = 1, 2, 3, etc.):

| Variable Pattern | Description | Example |
|------------------|-------------|---------|
| `DOWNLOAD_CLIENT_<N>_NAME` | Display name | `qBittorrent` |
| `DOWNLOAD_CLIENT_<N>_TYPE` | Client type | `qbittorrent` |
| `DOWNLOAD_CLIENT_<N>_ENABLED` | Enable this client | `true` |
| `DOWNLOAD_CLIENT_<N>_PRIORITY` | Client priority. **Lower wins**: 1 is tried before 2. | `1` |
| `DOWNLOAD_CLIENT_<N>_HOST` | Hostname or IP | `qbittorrent` |
| `DOWNLOAD_CLIENT_<N>_PORT` | Client port | `8080` |
| `DOWNLOAD_CLIENT_<N>_USE_SSL` | Use SSL/TLS | `false` |
| `DOWNLOAD_CLIENT_<N>_URL_BASE` | Path SABnzbd or NZBGet is served under, when it is not at the root | `/sabnzbd` |
| `DOWNLOAD_CLIENT_<N>_USERNAME` | Auth username | - |
| `DOWNLOAD_CLIENT_<N>_PASSWORD` | Auth password | - |
| `DOWNLOAD_CLIENT_<N>_API_KEY` | API key (SABnzbd, debrid, qBittorrent 5.2+) | - |
| `DOWNLOAD_CLIENT_<N>_WEB_UI_URL` | Address your browser uses to open the client's web UI from the Downloads page. Leave blank to derive it from `HOST` and `PORT`. Set it when `HOST` is a Docker hostname (such as `qbittorrent`) that your browser cannot resolve. | `https://qbit.example.org` |
| `DOWNLOAD_CLIENT_<N>_CATEGORY` | Default category | - |
| `DOWNLOAD_CLIENT_<N>_EXTERNAL_TORRENTS` | What to do with torrents Mydia did not add: `auto`, `adopt`, `category_only`, `ignore`. `category_only` works with qBittorrent and Transmission only. | `auto` |
| `DOWNLOAD_CLIENT_<N>_DOWNLOAD_DIRECTORY` | Shared folder the client saves in (does not change where it saves), or where Mydia saves files it fetches (debrid, seedbox) | - |
| `DOWNLOAD_CLIENT_<N>_PROVIDER` | Debrid provider (debrid only) | `real_debrid` |
| `DOWNLOAD_CLIENT_<N>_WATCH_FOLDER` | Watch folder (blackhole only) | `/downloads/watch` |
| `DOWNLOAD_CLIENT_<N>_COMPLETED_FOLDER` | Completed folder (blackhole only) | `/downloads/complete` |

> `DOWNLOAD_CLIENT_<N>_NAME` is required: clients are discovered by their `_NAME` variable, so a block without it is ignored.

**Client Types:** `qbittorrent`, `transmission`, `rqbit`, `rtorrent`, `blackhole`, `sabnzbd`, `nzbget`, `debrid`

```bash
# qBittorrent
DOWNLOAD_CLIENT_1_NAME=qBittorrent
DOWNLOAD_CLIENT_1_TYPE=qbittorrent
DOWNLOAD_CLIENT_1_HOST=qbittorrent
DOWNLOAD_CLIENT_1_PORT=8080
DOWNLOAD_CLIENT_1_USERNAME=admin
DOWNLOAD_CLIENT_1_PASSWORD=adminpass
# Alternative to username/password on qBittorrent 5.2 and newer. Generate the
# key in qBittorrent under Preferences, WebUI, API Key. When set, it takes
# precedence over the username and password. qBittorrent holds exactly one
# API key at a time, so generating a new one immediately invalidates the
# previous one and breaks any other integration still using it.
# DOWNLOAD_CLIENT_1_API_KEY=qbt_yourkeyhere

# Transmission
DOWNLOAD_CLIENT_2_NAME=Transmission
DOWNLOAD_CLIENT_2_TYPE=transmission
DOWNLOAD_CLIENT_2_HOST=transmission
DOWNLOAD_CLIENT_2_PORT=9091
DOWNLOAD_CLIENT_2_USERNAME=admin
DOWNLOAD_CLIENT_2_PASSWORD=adminpass

# rqbit
DOWNLOAD_CLIENT_3_NAME=rqbit
DOWNLOAD_CLIENT_3_TYPE=rqbit
DOWNLOAD_CLIENT_3_HOST=rqbit
DOWNLOAD_CLIENT_3_PORT=3030
# Optional, when rqbit HTTP basic auth is enabled
DOWNLOAD_CLIENT_3_USERNAME=admin
DOWNLOAD_CLIENT_3_PASSWORD=adminpass

# SABnzbd
DOWNLOAD_CLIENT_4_NAME=SABnzbd
DOWNLOAD_CLIENT_4_TYPE=sabnzbd
DOWNLOAD_CLIENT_4_HOST=sabnzbd
DOWNLOAD_CLIENT_4_PORT=8080
DOWNLOAD_CLIENT_4_API_KEY=your-sabnzbd-api-key

# NZBGet
DOWNLOAD_CLIENT_5_NAME=NZBGet
DOWNLOAD_CLIENT_5_TYPE=nzbget
DOWNLOAD_CLIENT_5_HOST=nzbget
DOWNLOAD_CLIENT_5_PORT=6789
DOWNLOAD_CLIENT_5_USERNAME=nzbget
DOWNLOAD_CLIENT_5_PASSWORD=tegbzn6789

# rTorrent (uses the XML-RPC path /RPC2 by default)
DOWNLOAD_CLIENT_6_NAME=rTorrent
DOWNLOAD_CLIENT_6_TYPE=rtorrent
DOWNLOAD_CLIENT_6_HOST=rtorrent
DOWNLOAD_CLIENT_6_PORT=8080
DOWNLOAD_CLIENT_6_USERNAME=admin
DOWNLOAD_CLIENT_6_PASSWORD=adminpass
```

### Debrid Clients

Debrid clients connect to a hosted debrid service rather than a self-hosted
torrent/usenet daemon. They require `TYPE=debrid`, an `API_KEY`, and a
`PROVIDER` selecting which service to use. `HOST`/`PORT` are ignored: each
provider's API endpoint is built in.

**Providers:** `real_debrid`, `all_debrid`, `premiumize`, `tor_box`

```bash
DOWNLOAD_CLIENT_7_NAME=Real-Debrid
DOWNLOAD_CLIENT_7_TYPE=debrid
DOWNLOAD_CLIENT_7_API_KEY=your-debrid-api-key
DOWNLOAD_CLIENT_7_PROVIDER=real_debrid
```

Swap `PROVIDER` for any of the values above (e.g. `all_debrid`, `premiumize`,
`tor_box`) to use a different service. Debrid clients default to a 24-hour
stall-detection grace period (vs. 60 minutes for other clients), since remote
caching can take longer to resolve a download.

### Blackhole Clients

Blackhole clients drop `.torrent` files into a watched folder for an external
client to pick up, and detect finished downloads in a completed folder. They
require `TYPE=blackhole`, a `WATCH_FOLDER`, and a `COMPLETED_FOLDER` instead of
host/port.

```bash
DOWNLOAD_CLIENT_8_NAME=Blackhole
DOWNLOAD_CLIENT_8_TYPE=blackhole
DOWNLOAD_CLIENT_8_WATCH_FOLDER=/downloads/watch
DOWNLOAD_CLIENT_8_COMPLETED_FOLDER=/downloads/complete
```

### Path Mappings

When a download client reports paths that Mydia sees somewhere else, map one to
the other. The same mappings can be made under **Admin > Configuration > Path
Mappings**. The remote path must be a folder,
not the filesystem root.

| Variable Pattern | Description | Example |
|------------------|-------------|---------|
| `PATH_MAPPING_<N>_REMOTE` | Path as the download client reports it | `/downloads/complete` |
| `PATH_MAPPING_<N>_LOCAL` | The same folder as Mydia sees it | `/data/downloads` |

How often Mydia checks its download clients is `DOWNLOAD_MONITOR_INTERVAL_MINUTES`
(default `2`).

## Media Servers

Plex runs as a bundled plugin. Each Plex server is an instance, numbered from 0.
The easiest setup is Admin > Configuration > Media Servers > Add server > Plex, which signs in
with your Plex account and finds your servers. To declare a server in the
environment instead:

```bash
PLUGIN_PLEX_0_NAME="Living room"
PLUGIN_PLEX_0_URL=http://192.168.1.20:32400
PLUGIN_PLEX_0_TOKEN=your-plex-token
# Optional
PLUGIN_PLEX_0_ENABLED=true
PLUGIN_PLEX_0_SYNC_WATCHED=on                        # on or off (default off)
PLUGIN_PLEX_0_SYNC_WATCHED_DIRECTION=bidirectional   # bidirectional, import or export
```

`PLUGIN_PLEX_<N>_URL` is required for a declared server. Servers declared this
way show as read-only in the UI. The URL you declare is the only private address
the plugin may reach for that server. `NAME` identifies the server across
restarts (it defaults to `plex-<N>`): renaming it creates a new server, and the
old one stays behind as a disabled server you can delete in the UI.

`MEDIA_SERVER_<N>_*` variables with `MEDIA_SERVER_<N>_TYPE=plex` still work and
are translated into Plex instances, but they are deprecated: Mydia logs a
warning at startup and shows a banner on the Media Servers page. Rename them to
`PLUGIN_PLEX_<N>_*`. Jellyfin keeps using `MEDIA_SERVER_<N>_*`:

```bash
MEDIA_SERVER_1_NAME=Jellyfin
MEDIA_SERVER_1_TYPE=jellyfin
MEDIA_SERVER_1_URL=http://192.168.1.30:8096
MEDIA_SERVER_1_TOKEN=your-jellyfin-api-key
# Optional
MEDIA_SERVER_1_ENABLED=true
```

## Plugins

How to install, approve and update plugins is in
[Install and manage plugins](../how-to/plugins.md). Settings for an installed
plugin can come from the environment. Install and
approve the plugin in the admin UI (or with `mydia-cli plugin install`) first;
these variables only fill in its settings.

```bash
PLUGIN_0_SLUG=assistant
PLUGIN_0_SETTINGS='{"base_url":"http://ollama.lan:11434/v1","model":"llama3.1"}'
```

`PLUGIN_<N>_SETTINGS` is a JSON object whose keys are the plugin's setting
keys. Settings set this way are applied at startup and when the plugin is
installed, and show as read-only in the plugin's Settings dialog. Keys the
plugin does not define, and URLs that are not full `http(s)` URLs, are skipped
with a warning in the log. Removing a variable leaves its last value in place,
editable in the UI. Values set this way are saved in Mydia's database, the same
as values entered in the Settings dialog, so an API key set by env is also in
the database and its backups.

A URL setting that the plugin uses to reach a server (such as the Assistant's
`base_url`) is added to the plugin's allowed hosts, as it is when you type it in
the Settings dialog.

The older `PLUGIN_<N>_NAME`, `_VERSION`, `_ENABLED`, `_PRIORITY`,
`_SOURCE_URL`, `_INTEGRITY_HASH` and `_GRANTED_CAPABILITIES` variables are
ignored.

### Plugin file overrides

```bash
PLUGINS_OVERRIDE_DIR=/config/plugin-overrides
```

A directory of `<slug>.wasm` files that replace the bytes of the plugin with
that slug, including a bundled one. The variable is read once at startup, so
restart after changing it. Replacing a `.wasm` file inside the directory needs
no restart: disable and enable that plugin to load it. It is meant for testing a
patched build; see
[Replace a bundled plugin's bytes](../../plugins/how-to/test-and-iterate.md#replace-a-bundled-plugins-bytes).

### Plugin sources

Extra signed plugin catalogs are declared with numbered variables, starting at 0.
Both variables are required for each source.

```bash
PLUGINS_SOURCE_0_URL=https://example.com/index.json
PLUGINS_SOURCE_0_PUBLIC_KEY=RWQ...
```

The URL must be `https`. The public key is the minisign key, the base64 line
starting with `RW` in the publisher's `.pub` file. (minisign 2.0 and later
needs `-E` when generating the key to produce this kind.) Declared sources show in
Admin > Plugins > Plugin sources as read-only, with a "Declared" badge.
Mydia trusts the declared key as given, and it replaces any key previously
pinned for that URL at startup. Removing a declaration disables the source
rather than deleting it. A missing key or an `http` URL is a config error at
startup. Sources can also be added in the admin UI, which shows the key
fingerprint to compare before you trust it. To publish a source of your own,
see [Publish your own plugin source](../../plugins/how-to/publish-a-source.md).

## Indexers

Configure multiple indexers using numbered variables (`<N>` = 1, 2, 3, etc.):

| Variable Pattern | Description | Example |
|------------------|-------------|---------|
| `INDEXER_<N>_NAME` | Display name | `Prowlarr` |
| `INDEXER_<N>_TYPE` | Indexer type | `prowlarr` |
| `INDEXER_<N>_ENABLED` | Enable this indexer | `true` |
| `INDEXER_<N>_PRIORITY` | Display order only, does not affect searching | `1` |
| `INDEXER_<N>_BASE_URL` | Indexer base URL | `http://prowlarr:9696` |
| `INDEXER_<N>_API_KEY` | Indexer API key | - |
| `INDEXER_<N>_API_PATH` | Newznab only. Endpoint path appended to the base URL; defaults to `/api` | `/api` |
| `INDEXER_<N>_INDEXER_IDS` | Comma-separated indexer IDs | `1,2,3` |
| `INDEXER_<N>_CATEGORIES` | Comma-separated categories | `movies,tv` |
| `INDEXER_<N>_RATE_LIMIT` | Maximum requests **per minute**. Unset means no limit. | - |
| `INDEXER_<N>_TIMEOUT` | Request timeout in milliseconds | - |

**Indexer Types:** `prowlarr`, `jackett`, `newznab`, `public`

```bash
# Prowlarr
INDEXER_1_NAME=Prowlarr
INDEXER_1_TYPE=prowlarr
INDEXER_1_BASE_URL=http://prowlarr:9696
INDEXER_1_API_KEY=your-prowlarr-api-key

# Jackett
INDEXER_2_NAME=Jackett
INDEXER_2_TYPE=jackett
INDEXER_2_BASE_URL=http://jackett:9117
INDEXER_2_API_KEY=your-jackett-api-key

# Newznab (works with any Newznab-compatible indexer)
INDEXER_3_NAME=NZB Indexer
INDEXER_3_TYPE=newznab
INDEXER_3_BASE_URL=https://indexer.example
INDEXER_3_API_KEY=your-newznab-api-key
# Optional; defaults to /api
INDEXER_3_API_PATH=/api
```

!!! note "Legacy `nzbhydra2` type"
    Existing configurations with `INDEXER_<N>_TYPE=nzbhydra2` keep working;
    Mydia accepts the legacy value and treats it as `newznab`. New
    configurations should use `newznab`.

## Tracker Rules

Override the seeding terms a tracker reports: its minimum ratio, minimum seed
time and whether it is private. A rule names the tracker as search results show
it (one Prowlarr or Jackett connection fronts many trackers), matched ignoring
case. Leave a variable unset to keep what the tracker reports. Downloads keep
the terms in force when they were grabbed, so a later change never affects a
torrent already seeding.

| Variable Pattern | Description | Example |
|------------------|-------------|---------|
| `TRACKER_RULE_<N>_TRACKER` | Tracker name, required | `Velvet Lantern` |
| `TRACKER_RULE_<N>_SEED_RATIO` | Minimum share ratio | `1.0` |
| `TRACKER_RULE_<N>_SEED_TIME` | Minimum seed time in **minutes** | `4320` |
| `TRACKER_RULE_<N>_PRIVATE` | Treat the tracker as private (`true`) or public (`false`) | `true` |
| `TRACKER_RULE_<N>_GRAB_LIMIT` | Most grabs per rolling 24 hours | `5` |
| `TRACKER_RULE_<N>_QUERY_LIMIT` | Most searches per rolling 24 hours | `50` |

Both limits are optional. At the grab limit, automatic searches skip the
tracker's releases and manual search marks them with the reason. The search
limit applies to an indexer whose name matches the tracker, such as a built-in
indexer or a Jackett feed for one tracker; trackers reached through Prowlarr
rely on Prowlarr's own limits. Search counts reset when Mydia restarts.

Overrides can also be added under **Admin > Configuration > Indexers > Tracker
terms**, which lists the trackers seen in recent searches. A value set there
replaces the environment value for the same tracker; a field left empty there
keeps the environment value. An override that matched no
search result or grab in 30 days is flagged as stale; the usual cause is a
tracker renamed in Prowlarr.

## Automatic Search

| Variable | Description | Default |
|----------|-------------|---------|
| `AUTO_SEARCH_ON_ADD` | Search for a movie or show as soon as it is added | `true` |
| `MINIMUM_AVAILABILITY` | When automatic search may start looking for a movie: `announced`, `in_cinemas` or `released`. Each movie can override it | `released` |
| `AUTO_SEARCH_MIN_SEEDERS` | Minimum seeders a result must report for an automatic search to consider it. A hard filter applied before ranking, so a torrent below it is removed rather than demoted. Manual searches have their own control, and Usenet results report no seeders and are exempt | `0` (filters nothing) |

Some indexers report zero seeders when they could not read the count rather than when a torrent is dead, so any nonzero floor can silently empty their
results. See [How Mydia decides which release to grab](../explanation/quality-decisions.md#minimum-seeders-is-a-filter-and-the-only-one-you-are-likely-to-set)
before raising it. The minimum is also settable under **Admin > System > Settings > Downloads**.

## PostgreSQL Configuration

For PostgreSQL deployments. Every image supports both databases:

| Variable | Description | Default |
|----------|-------------|---------|
| `DATABASE_TYPE` | `postgres` or `sqlite`. The container refuses to start when `DATABASE_HOST` is set without it | `sqlite`; `postgres` in the `-pg` images |
| `DATABASE_URL` | Everything below in one `postgres://user:password@host:5432/mydia` URL, instead of the separate variables | - |
| `DATABASE_HOST` | PostgreSQL hostname, or the directory of its Unix socket (`/run/postgresql`) | `localhost` |
| `DATABASE_PORT` | PostgreSQL port | `5432` |
| `DATABASE_NAME` | Database name | `mydia` |
| `DATABASE_USER` | Database username | `postgres` |
| `DATABASE_PASSWORD` | Database password | - |
| `DATABASE_SSL_MODE` | `disable` never uses TLS. `require` always does, without checking the server's certificate. `verify-ca` checks the certificate, and `verify-full` also checks the host name. Anything else uses TLS when the server offers it | `prefer` |
| `PGSSLROOTCERT` | File with certificate authorities to trust besides the public ones, for `verify-ca` and `verify-full` | - |
| `POOL_SIZE` | Connection pool size | `10`; `5` with SQLite |

## Remote Access (P2P)

| Variable | Description | Default |
|----------|-------------|---------|
| `P2P_KEYPAIR_PATH` | Path to store the P2P keypair for persistent node identity | `/config/p2p_keypair.bin`; outside a container, `p2p_keypair.bin` in the data directory |
| `P2P_BIND_PORT` | UDP port for direct peer-to-peer connections (enables hole punching) | Random |

| `EXTERNAL_URL` | Address players can reach this server at directly, such as `https://mydia.example.com`, offered to them first | - |
| `ADDITIONAL_DIRECT_URLS` | More such addresses, comma-separated | - |
| `PUBLIC_IP_ENABLED` | Look up the server's public IP address and offer it to players too. `false` or `0` turns it off | `true` |

!!! note
    Keep the keypair file with your backups. Without it the node ID changes and paired devices can't reconnect.

## Metadata Relay

| Variable | Description | Default |
|----------|-------------|---------|
| `METADATA_RELAY_URL` | URL for the metadata relay service | `https://relay.mydia.dev` |

The metadata relay proxies requests to TVDB/TMDB and handles remote access relay connections. See [Architecture](../../contributing/architecture.md) for details.

## Update Check

| Variable | Description | Default |
|----------|-------------|---------|
| `UPDATE_CHECK_ENABLED` | Ask the metadata relay whether a newer Mydia release exists | `true` |

Mydia checks shortly after startup and once a week after that, and shows a newer release on **Admin > System > Status**. The check sends four values and nothing else:

- a random install ID, generated for this check and used nowhere else
- the Mydia version
- the CPU architecture
- the database type (`sqlite` or `postgres`)

The relay keeps one record per install per week and does not store your IP address. That record is also how the developers count active installs and decide which versions and platforms to prioritise. Nothing about your library, accounts or network is sent.

To turn it off, set `UPDATE_CHECK_ENABLED=false`, or switch off **Check for updates** under **Admin > System > Settings > Updates**. When the variable is set, it overrides the switch.

## Smart Space

| Variable | Description | Default |
|----------|-------------|---------|
| `SMART_SPACE_ENABLED` | Automatically move watched TV to the trash to free space | `false` |
| `SMART_SPACE_UNIT` | What gets trashed at a time: `season` or `episode` | `season` |
| `SMART_SPACE_GRACE_DAYS` | Days to wait after the last watch before trashing. `0` or more | `7` |
| `SMART_SPACE_WATCHED_BY` | Who must have watched it: `all_started` (everyone who started it), `any` (one user is enough) or `selected` | `all_started` |
| `SMART_SPACE_SELECTED_USERS` | Comma-separated usernames, read when `SMART_SPACE_WATCHED_BY` is `selected` | (empty) |

## Language

| Variable | Description | Default |
|----------|-------------|---------|
| `DOWNLOAD_AUDIO_LANGUAGE` | Audio that automatic and manual search prefer when choosing a release: `original` for the show or film's own language, or a language code such as `en`, which prefers that dub and falls back to the original. Each show can override it from its page | `original` |
| `AUDIO_LANGUAGE` | Audio track that plays, as a comma-separated list tried in order, for example `original,en`. When none matches, the track the file marks as default plays | `original,en` |
| `PREFER_DEFAULT_AUDIO_TRACK` | Play the track the file marks as default and ignore `AUDIO_LANGUAGE` | `false` |
| `DOWNLOAD_SUBTITLE_LANGUAGE` | Subtitles to go and fetch, comma-separated, for example `en,es`. Decides what a season fetch looks for and what subtitle search starts from | `en` |
| `SUBTITLE_PLAYBACK_LANGUAGE` | Subtitle track to switch on for a show nobody has chosen one for, as a comma-separated list tried in order. Empty means no automatic subtitle | (empty) |
| `SUBTITLE_LANGUAGE` | Legacy name for `DOWNLOAD_SUBTITLE_LANGUAGE` and still read as the same setting. It names what to acquire, as it always did; only the key it lives under moved | `en` |
| `DEFAULT_UI_LANGUAGE` | Interface language for users on Automatic whose browser asks for no language Mydia has translated. A gettext code such as `es` or `pt_BR`; an untranslated code falls back to English. | `en` |
| `METADATA_LANGUAGE` | Language sent to TMDB/TVDB for titles, descriptions, and posters. Accepts ISO 639-1 codes (`de`) or BCP 47 tags (`de-DE`, `pt-BR`). | `en-US` |

Download audio and playback audio are separate settings. The first decides which release is downloaded, the second which of its tracks plays. Subtitles split the same way: `DOWNLOAD_SUBTITLE_LANGUAGE` decides what gets fetched, `SUBTITLE_PLAYBACK_LANGUAGE` which track switches on. `SUBTITLE_LANGUAGE` keeps working and still means acquisition: its meaning never changed, only where the setting lives.

Every variable in this section can also be set from **Admin > System > Settings**, under **Language**. An environment variable overrides the database value and locks the field there. Playback audio and the default-track option appear only when the player is enabled.

## Outbound Proxy

Send Mydia's outbound internet requests (indexers, metadata, torrent file fetches, update checks) through an HTTP or HTTPS proxy. See [Outbound proxy](configuration.md#outbound-proxy) for what is and is not proxied.

| Variable | Description | Default |
|----------|-------------|---------|
| `MYDIA_PROXY_URL` | Proxy address, such as `http://proxy.lan:3128` or `http://user:pass@proxy.lan:3128`. Only `http://` and `https://` proxies are supported, not SOCKS. | - |
| `MYDIA_PROXY_BYPASS` | Comma-separated hosts that always connect directly, such as `nas.local,.example.com,192.168.50.0/24` | - |
| `MYDIA_PROXY_TARGET` | Where proxied requests go: `url` (the proxy above) or `vpn` (Mydia's built-in VPN). See [Send indexer traffic through the VPN](configuration.md#send-indexer-traffic-through-the-vpn). | `url` |
| `MYDIA_PROXY_INDEXERS` | `true` or `false`: send indexer requests (searches, definition sync, `.torrent` and NZB fetches, FlareSolverr) through the target. | `true` |
| `MYDIA_PROXY_METADATA` | `true` or `false`: send metadata, image and subtitle requests through the target. | `true` |
| `MYDIA_PROXY_OTHER` | `true` or `false`: send all other outbound requests through the target. | `true` |

The standard proxy URL variables are used only when no proxy URL is set anywhere in Mydia: not in the YAML config, not under **Admin > System > Settings**, and not in `MYDIA_PROXY_URL`. Mydia then uses the first one that is set: `HTTPS_PROXY`, `https_proxy`, `HTTP_PROXY`, `http_proxy`. The bypass list is resolved separately: when no bypass list is set in Mydia, it falls back to `NO_PROXY`, then `no_proxy`, whichever proxy URL is in use. Among Mydia's own settings, the `MYDIA_` variables win over **Admin > System > Settings**, which wins over the YAML config.

An unusable `MYDIA_PROXY_URL` is rejected with an error at startup, unless the built-in VPN is the proxy, which leaves the URL unused. An unusable `HTTPS_PROXY` or `HTTP_PROXY` (a SOCKS URL, say) is ignored with a logged warning, requests go direct, and the settings page shows why.

!!! warning "Upgrading"
    If your container already sets `HTTPS_PROXY` or `HTTP_PROXY`, Mydia starts using it after you upgrade. Add the hosts that should stay direct to `NO_PROXY` or `MYDIA_PROXY_BYPASS` first.

## FlareSolverr

FlareSolverr is a proxy server used to bypass Cloudflare protection on indexer sites. Used by Cardigann indexers that require browser-based challenge solving.

| Variable | Description | Default |
|----------|-------------|---------|
| `FLARESOLVERR_URL` | FlareSolverr instance URL | - |
| `FLARESOLVERR_ENABLED` | Enable FlareSolverr integration | `true` when `FLARESOLVERR_URL` is set, else `false` |
| `FLARESOLVERR_TIMEOUT` | Request timeout in milliseconds | `60000` |
| `FLARESOLVERR_MAX_TIMEOUT` | Maximum timeout in milliseconds | `120000` |
| `FLARESOLVERR_MAX_CONCURRENT_REQUESTS` | How many FlareSolverr requests run at once across all indexers. Raise it only if FlareSolverr has the memory for several Chrome tabs. | `1` |

## Automatic Quality Upgrades

These pace the daily upgrade sweep instance-wide. Which items it considers is set per quality profile instead; see [Quality Profiles](quality-profiles.md#upgrade-rules).

| Variable | Description | Default |
|----------|-------------|---------|
| `UPGRADE_SWEEP_ENABLED` | Master switch for the daily upgrade sweep. `false` stops all automatic upgrades without editing any profile | `true` |
| `UPGRADE_SWEEP_BATCH_SIZE` | Maximum indexer searches one sweep run may cost. Counts searches, not items: a season pack covers a whole season for one | `50` |
| `MYDIA_TRASH_DIR` | Where replaced and deleted files are moved. Must be outside every library path. Unset trashes into `.mydia-trash` beside each library | Beside each library |

See [Automatic Quality Upgrades](../how-to/automatic-quality-upgrades.md) for what these cost you in disk.

## Streaming

| Variable | Description | Default |
|----------|-------------|---------|
| `MAX_TRANSCODE_HEIGHT` | Ceiling in pixels on the output height of any transcode, for example `720`. Unset means no ceiling and a transcode keeps the source resolution | No limit |
| `HWACCEL` | Hardware video encoding: `auto` (use it when a probe succeeds), `vaapi` or `off` | `auto` |
| `HWACCEL_DEVICE` | Render device to use on a server with several GPUs, for example `/dev/dri/renderD129` | First one that works |

A transcode only happens when a file's codec is not playable as-is, or when a player asks for a quality below the source. This ceiling bounds those; it never
upscales, and it does not apply when a file is streamed without re-encoding. Set it on a server that cannot encode 4K in realtime, which is what an
incompatible 4K file would otherwise ask of it. Also settable under **Admin > System > Settings > Streaming**.

## Advanced Configuration

| Variable | Description | Default |
|----------|-------------|---------|
| `LOG_LEVEL` | Log level (debug, info, warning, error) | `info` |
| `MYDIA_DEBUG` | `true` turns on debug logging | `false` |
| `CRASH_REPORTING_ENABLED` | Share crash reports with the developers. A choice made under **Admin > System > Settings** wins over the variable | `false` |
| `MYDIA_METRICS_ENABLED` | Serves Prometheus metrics at `/metrics`: memory, request latency, background jobs, library size, downloads, active streams and indexer searches. The endpoint has no authentication, so keep it off your public reverse proxy, including the HTTPS player port when the player is enabled. Accepts `true`, `1`, `yes`, `on`. See [Monitoring with Prometheus](../how-to/monitoring-with-prometheus.md) | `false` |
| `MYDIA_GENERATED_DIR` | Folder for the files Mydia generates: covers, preview thumbnails, uploaded posters and avatars | `/data/generated`; outside a container, `generated` in the data directory |
| `SKIP_BACKUPS` | Skip the automatic database snapshot Mydia takes before applying pending migrations. SQLite only, since PostgreSQL has no automatic backup to skip. Accepts `true`, `1`, `yes`, `on` | `false` |
| `MYDIA_TOOLS_AUTO_PROVISION` | Download FFmpeg, FFprobe and fpcalc when they are missing. The Docker image already has them | `true` |
| `FFMPEG_PATH`, `FFPROBE_PATH`, `FPCALC_PATH` | Use this executable instead of the one Mydia finds | - |
| `JOBS_POLL_INTERVAL` | How often due background jobs are picked up, in milliseconds | `1000` |
| `JOBS_MAX_AGE_DAYS` | Days finished background jobs are kept | `7` |

See [Backing Up and Restoring](../how-to/backup-restore.md) for what the automatic backup does, where it writes, and what it does not protect you from.

See [Configuration](configuration.md#configuration-precedence) for how these variables interact with database settings and the YAML config file.

## Deprecated Names

Some variables were named after parts of the server that Mydia used before 1.0.
They have new names. The old ones are deprecated, but they keep working and there
is no plan to remove them, so an existing setup needs no change.

!!! warning "Check for a `SECRET_KEY` or `JWT_SECRET_KEY` you already set"
    If the container already gets one of these for something else, for example from a
    shared `.env` file, Mydia now uses it instead of the old name. A different
    `SECRET_KEY` stops authenticator codes from working, and a different
    `JWT_SECRET_KEY` signs everyone out. Remove it, or give it the value of the old
    variable, before you upgrade.

| Deprecated | Use instead |
|------------|-------------|
| `SECRET_KEY_BASE` | `SECRET_KEY` |
| `GUARDIAN_SECRET_KEY` | `JWT_SECRET_KEY` |
| `PHX_HOST` | `URL_HOST` |
| `PHX_IP` | `LISTEN_ADDRESS` |
| `OBAN_POLL_INTERVAL` | `JOBS_POLL_INTERVAL` |
| `OBAN_MAX_AGE_DAYS` | `JOBS_MAX_AGE_DAYS` |

To switch, rename the variable and keep its value: with the same secrets, sign-ins
and authenticator codes carry on working. When both names are set, the new one
wins unless it is empty. Mydia lists the deprecated names it is using in the log when it starts.

Mydia 0.21 and earlier, and 1.0.0-beta.1, read only the old names, apart from
`URL_HOST`. Keep the old names for as long as you might go back to one of those
versions.
