# Configuration Reference

Mydia supports multiple configuration sources with a defined precedence order.

## Configuration Sources

### 1. Environment Variables (Highest Priority)

Environment variables override all other configuration sources. See [Environment Variables](environment-variables.md) for complete reference.

### 2. Database Settings

Settings configured through the Admin UI are stored in the database and persist across restarts.

Access via **Admin > System > Settings**.

### 3. YAML Configuration File

In Docker, place a `config.yml` file in the `/config` directory:

```yaml
# /config/config.yml
media:
  movies_path: /media/movies
  tv_path: /media/tv
```

Restart Mydia after changing the file. The log says at startup which file was read, or where Mydia looked when there is none. Keys must be nested under their section as shown: a key in the wrong place is ignored without an error, so check **Admin > System > Settings** after a change: a value from the file has a `YAML` badge.

Outside Docker, Mydia reads `config/config.yml` in its working directory. To use another file, set `MYDIA_CONFIG_FILE` or start Mydia with `--config <path>`.

!!! note
    The Docker image reads `/config/config.yml` since 1.0. Mydia 0.21 and earlier images do not; use [environment variables](environment-variables.md) there. A file mounted at `/app/config/config.yml` is still read when `/config/config.yml` does not exist.

Settings are grouped in sections, as in
[`config.example.yaml`](https://github.com/getmydia/mydia/blob/master/config.example.yaml).

### 4. Built-in Defaults (Lowest Priority)

Defaults are used when no other configuration is specified.

## Configuration Precedence

Configuration is loaded in this order (highest to lowest priority):

1. **Environment Variables** - Override everything
2. **Database Settings** - Configured via Admin UI
3. **YAML File** - From `config.yml`
4. **Built-in Defaults**

Configuration is validated when the application starts, before the rest of the
system comes up, so an invalid value is reported at boot rather than at first
use.

Most settings saved in the admin UI take effect at once, without a restart. A change to
an environment variable takes a restart. Restart after editing the YAML file too:
Mydia does not watch it, and otherwise reads it again only when a setting is saved
in the admin UI. What Mydia needs
before it can open the database never comes from the admin UI: the port
(`PORT`, or `server.port` in the YAML file), the listening address
([`LISTEN_ADDRESS`](environment-variables.md#server-configuration)) and the database
itself (see [PostgreSQL Support](../how-to/postgresql.md)).

For why the layers exist and what the database layer buys you, see
[Why Configuration Is Layered](../explanation/configuration-model.md).

## Outbound proxy

If your server can only reach the internet through an HTTP or HTTPS proxy, configure it once and Mydia sends its outbound internet requests through it: indexer searches (both Cardigann engines), metadata, torrent file fetches and update checks.

```yaml
# /config/config.yml
proxy:
  url: http://proxy.lan:3128
  bypass: nas.local,.example.com,192.168.50.0/24
```

`url` may carry credentials (`http://user:pass@proxy.lan:3128`); they are masked wherever Mydia shows the setting. The port defaults to 80 for `http://` and 443 for `https://`. SOCKS proxies are not supported. A Mydia proxy setting that cannot be used, such as a SOCKS URL or a port outside 1 to 65535, is rejected with an error naming the setting. An unusable `HTTPS_PROXY` or `HTTP_PROXY` is ignored instead: Mydia logs a warning, connects directly, and shows the problem in the **Proxy** section of the settings page.

The same settings are available as `MYDIA_PROXY_URL` and `MYDIA_PROXY_BYPASS` (see [Environment Variables](environment-variables.md#outbound-proxy)) and under **Admin > System > Settings**, in the **Proxy** section. That section shows the current value and where it came from, and its **Test proxy** button checks that the metadata relay is reachable through the proxy. When no Mydia setting is present, the standard `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` variables are used.

### Which requests use the proxy

These always connect directly:

- `localhost` and single-word names with no dot, such as the Docker service name `qbittorrent`
- private, loopback, link-local, carrier-grade NAT and unique-local IP addresses
- anything matching `bypass`

Everything else goes through the proxy. A name that contains a dot, such as `nas.local`, goes through the proxy unless you list it in `bypass`.

`bypass` is a comma-separated list. Each entry is one of:

| Entry | Matches |
|-------|---------|
| `tracker.example.com` | that host and its subdomains |
| `.example.com` or `*.example.com` | `example.com` and its subdomains |
| `192.168.50.7` | that address |
| `192.168.50.0/24` | every address in the range |
| `*` | everything, which turns the proxy off |

### Send indexer traffic through the VPN

Instead of your own proxy, you can send requests through Mydia's built-in VPN (see [the VPN settings](environment-variables.md#built-in-torrent-client)). Set the proxy target to **Built-in VPN** (`proxy.target: vpn`, or `MYDIA_PROXY_TARGET=vpn`) and choose which kinds of request use it:

| Category | Setting | Covers |
|----------|---------|--------|
| Indexers | `proxy.indexers` | searches (both Cardigann engines, Torznab and Newznab, Prowlarr and Jackett), definition sync, `.torrent` and NZB fetches, FlareSolverr |
| Metadata | `proxy.metadata` | metadata, images and subtitles |
| Other | `proxy.other` | every other outbound request |

Each defaults to on. Download clients on your network (qBittorrent, Transmission, NZBGet, ...), media servers, S3 storage and remote access (P2P) always connect directly. Debrid services follow the **Other** toggle, while the `.torrent` files Mydia fetches for them follow **Indexers**.

With the VPN as target, a request routed to it is never sent directly. While the VPN is down or has not passed its leak check, requests are refused with the reason shown. Names are looked up through the tunnel too. Private addresses and single-word host names, such as `prowlarr`, connect directly. A LAN indexer with a dotted name, such as `prowlarr.lan`, must be added to `bypass`.

### What is not proxied

- The built-in torrent client. It has its own network settings.
- Remote access (P2P).
- Requests that FlareSolverr makes itself. What it fetches is configured in FlareSolverr.

Mydia's own requests to FlareSolverr follow the rules above. A Docker service name such as `flaresolverr` or a private address connects directly, but a name with a dot, such as `flaresolverr.lan`, goes through the proxy. Add that host to `bypass`.

Plugins always need DNS to work inside the Mydia container, and so does the Prowlarr-based Cardigann engine behind an HTTP proxy of your own. With the built-in VPN, that engine's names are looked up through the tunnel instead. Mydia looks up each site itself first and refuses private addresses. It then gives your proxy the site's name, which the proxy looks up again, so what the proxy may reach is up to the proxy's own rules. A plugin endpoint you approved that resolves to a private or loopback address, such as a media server on your LAN, connects directly.

## Plugin instances

For installing, approving and updating plugins, see
[Install and manage plugins](../how-to/plugins.md). Plugin instances can be
declared in YAML. Keys under `settings` are the
plugin's own settings. `name` identifies the instance across restarts.

```yaml
plugin_instances:
  - plugin: plex
    name: Living room
    enabled: true
    settings:
      url: http://192.168.1.20:32400
      token: your-plex-token
      sync_watched: "on"
```

Declared instances overlay the ones created in the UI and are shown read-only.
If one disappears from the config it becomes a disabled instance you manage in
the UI, so its linked accounts are kept. `media_servers:` entries with
`type: plex` are translated into `plugin_instances` entries and are deprecated.

The same instances can be declared with `PLUGIN_<SLUG>_<N>_<KEY>` environment
variables; see [Media Servers](environment-variables.md#media-servers).

Settings for installed plugins can be declared under `plugin_settings`:

```yaml
plugin_settings:
  - slug: assistant
    settings:
      base_url: http://ollama.lan:11434/v1
      model: llama3.1
```

Environment variables override these; see
[Plugins](environment-variables.md#plugins). `plugin_installs:` is no longer
read.

Signed plugin sources can be declared under `plugin_sources`:

```yaml
plugin_sources:
  - url: https://example.com/index.json
    public_key: RW...
```

`PLUGINS_SOURCE_<N>_URL` and `PLUGINS_SOURCE_<N>_PUBLIC_KEY` environment
variables add to these sources, they do not replace them. See
[Plugin sources](environment-variables.md#plugin-sources).

Plugin limits live in the `plugins:` block, among them:

```yaml
plugins:
  setup_timeout_ms: 30000       # time allowed for one setup wizard step
  store_max_keys: 1000000       # stored entries per instance
  store_max_bytes: 268435456    # stored bytes per instance (256 MiB)
```

`plugins.index_url` can point at a staging official index, but then
`plugins.index_public_key` is required. `plugins.extra_source_urls` is no longer
read; declare sources with `plugin_sources` instead.
