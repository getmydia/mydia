# VPN split routing: Mydia's own traffic through the built-in VPN

Status: approved design, 2026-11-28. Answers issue #1543. Builds on
`design/specs/2026-11-04-builtin-torrent-vpn-design.md`,
`design/specs/2026-11-12-ui-builtin-torrent-vpn-design.md` and
`design/specs/2026-11-16-outbound-http-proxy-design.md` (#1437).

## Goal

In some regions indexers and metadata providers are blocked while BitTorrent
traffic works fine. An operator there turns on the built-in VPN, sends
indexer searches, `.torrent` fetches and metadata through it, and lets rqbit
download and seed on the direct connection. An operator anywhere chooses, per
category, which of Mydia's own requests use the outbound proxy, and the
proxy can be an external URL or the built-in VPN. The VPN no longer requires
the built-in torrent client, so a qBittorrent user can tunnel indexer
traffic too. Nothing that is meant to be tunneled ever goes direct.

## Where Mydia stands

- `Mydia.Net.ProxyAdapter` is the global Req adapter. It sends every request
  through one configured proxy (`proxy.url` or `HTTPS_PROXY` and friends)
  unless the host is on the bypass list or is a private or loopback IP
  literal. There is no notion of what a request is for.
- The built-in VPN is patched gluetun in split mode: sockets owned by one
  group, `SPLIT_TUNNEL_GID` (`mydia-torrent`), are marked, routed through the
  tunnel and kill-switched. Gluetun joins that group itself, so its own
  traffic is tunneled. `rqbit` and `torrent-curl` are installed setgid
  `mydia-torrent`, so whenever gluetun runs, rqbit is tunneled.
- The VPN is part of the built-in client. Its settings are `vpn_*` fields in
  the `built_in_torrent` section, `Vpn` and `LeakCheck` run under
  `BuiltIn.Supervisor` (started only when the built-in client is enabled),
  `BuiltIn.Status` holds engine, VPN and port state as one struct, and
  `docker/vpn-preflight.sh` does not start gluetun when
  `MYDIA_TORRENT_ENABLED` is false.
- Gluetun has a built-in HTTP proxy (`HTTPPROXY=on`). At the pinned
  `v3.41.3` its CONNECT handler (`internal/httpproxy/https.go`) dials with a
  zero `net.Dialer{}`, so it resolves through the system resolver. In split
  mode `/etc/resolv.conf` is left alone and points at Docker's DNS, and port
  53 traffic from uid 0 is exempt from the redirect to gluetun's DNS server.
  Unpatched, proxied hostnames would resolve outside the tunnel: a leak, and
  poisoned or failed answers in exactly the regions this feature is for.

## Decisions and why

- **One proxy target, per-category toggles, three categories.** A single
  target (external URL or built-in VPN) plus on/off per category covers the
  issue's use case and today's global proxy. Per-category targets were
  rejected as more UI and config than the need justifies; more categories
  were rejected to keep the settings small.
- **Gluetun's HTTP proxy, bound to loopback, as the VPN target.** It already
  runs in the tunneled group, so its outbound traffic is tunneled and
  kill-switched with no new routing rules, and `ProxyAdapter` reuses all of
  #1437's handling (redirect re-routing, SSRF-gate pinning, its own Finch
  pool). Rejected: bundling tinyproxy setgid into the group (another binary
  to package and supervise); marking the BEAM's sockets (needs
  `CAP_NET_ADMIN` in the BEAM, which the VPN design forbids).
- **Patch 0003 for proxy DNS.** The proxy's dialers resolve through
  gluetun's own DNS server, whose upstream is tunneled.
- **Torrents direct by swapping the split group, not a second binary.** A
  second group, `mydia-vpn`, is added. With torrents through the VPN,
  `SPLIT_TUNNEL_GID` is `mydia-torrent` (today's behaviour: gluetun and
  rqbit tunneled). With torrents direct, it is `mydia-vpn`: only gluetun,
  and so its proxy, is tunneled; rqbit keeps its setgid `mydia-torrent` and
  is unmarked. No patch change, no second rqbit, and downloads stay group
  `mydia-torrent` either way. The cost is that changing the toggle restarts
  gluetun, which the root loop already does on any settings change.
- **The VPN is its own feature.** It gets its own config section, supervisor,
  status and settings row, and runs whether or not the built-in client is
  enabled. Clean break: the `built_in_torrent.vpn_*` keys move, with no alias
  period.
- **Fail closed.** With the VPN as target, a proxied request while the
  tunnel is down, or before the proxy leak check has passed, fails with a
  typed error. It never falls back to direct.
- **Out of scope:** bundling Mihomo and the extra protocols the issue lists
  (an external Mihomo already plugs in through `proxy.url`), SOCKS,
  per-category targets, routing iroh or FlareSolverr's own fetches.

## Configuration

### `vpn` section (new)

The `vpn_*` fields of `built_in_torrent` move here without the prefix:
`enabled`, `provider`, `type`, `openvpn_user`, `openvpn_password`,
`wireguard_private_key`, `wireguard_addresses`, `server_countries`,
`server_regions`, `server_cities`, `server_hostnames`, `port_forwarding`.
Types, defaults, redaction and validation are unchanged. The env variables
are unchanged (`MYDIA_VPN_SERVICE_PROVIDER`, `MYDIA_VPN_*`).

A data migration renames database overlay keys
(`built_in_torrent.vpn_provider` to `vpn.provider`, and so on). A YAML file
still carrying `built_in_torrent.vpn_*` keys logs a startup warning naming
each moved key and its new name, and the keys are ignored.

### `built_in_torrent.through_vpn` (new)

| Field | Env | Default |
| --- | --- | --- |
| `through_vpn` | `MYDIA_TORRENT_THROUGH_VPN` | `true` |

With the VPN on, `true` tunnels rqbit (today's behaviour) and `false` runs it
on the direct connection. Ignored when the VPN is off. The default keeps
existing installs unchanged.

### `proxy` section (extended)

| Field | Env | Default | Meaning |
| --- | --- | --- | --- |
| `target` | `MYDIA_PROXY_TARGET` | `url` | `url`: the external proxy in `url` or the standard variables. `vpn`: the built-in VPN's loopback proxy. |
| `indexers` | `MYDIA_PROXY_INDEXERS` | `true` | Indexer searches (both Cardigann engines, Torznab/Newznab, Prowlarr, Jackett), definition sync, `.torrent` and NZB fetch, FlareSolverr requests. |
| `metadata` | `MYDIA_PROXY_METADATA` | `true` | Metadata relay requests, images, subtitles. |
| `other` | `MYDIA_PROXY_OTHER` | `true` | Every request not in another category and not always direct. |

`url` and `bypass` keep their meaning. With all three toggles on and
`target: url`, routing is exactly today's. `target: vpn` with the VPN not
configured is a validation error on the section.

### Always direct

These requests never use the proxy and have no toggle: download clients,
media servers (Plex, Jellyfin), S3 storage, p2p and remote access, the
gluetun control server, and the leak check's own requests. Private and
loopback IP literals stay direct as today.

## Components

### Egress categories (`Mydia.Net.Egress`)

A request carries its category in Req's private map
(`Req.Request.put_private(req, :mydia_egress, category)`), with category one
of `:indexers`, `:metadata`, `:other`, `:direct`. `Mydia.Net.Egress`
provides `tag/2` for `%Req.Request{}` and an options helper for one-shot
`Req.get/2`-style callers. An untagged request is `:other`.

Each call site is tagged once, at the module that builds its requests (about
25 files: `lib/mydia/indexers/**`, `lib/mydia/downloads/torrent_fetch.ex`,
`lib/mydia/metadata/provider/http.ex`, `lib/mydia/subtitles/**`, the
download and media server clients, `lib/mydia/storage/s3*`,
`lib/mydia/remote_access*`, `lib/mydia/p2p/relay_list.ex`, and so on). A
test walks `lib/` for `Req.` calls and fails on any file not in an explicit
classification list, so new code cannot land in `:other` by accident.

### Routing (`Mydia.Net.Proxy`, `Mydia.Net.ProxyAdapter`)

`Mydia.Net.Proxy` gains the target and category toggles. `route/2` becomes
`route/3` (proxy, host, category) and decides in order:

1. `:direct` category: direct.
2. Category toggle off: direct.
3. Host on the bypass list: direct.
4. Otherwise: the target.

`ProxyAdapter`'s existing rules (caller-supplied proxy or `:finch`, private
IP literals, SSRF-gate pinning, restoring `connect_options` for redirects)
are unchanged and apply before routing. A redirect keeps the original
request's category.

With `target: vpn`, the target resolves to `http://127.0.0.1:8888` only while
`Vpn.Status` reports the tunnel up and the proxy leak check passed. Otherwise
`ProxyAdapter` returns an `%Mydia.Net.Proxy.VpnUnavailableError{reason: reason}`
exception without opening a connection. `Mydia.Net.Proxy.describe_error/2`
renders it ("Built-in VPN is not connected: ..."), so indexer health, search
errors and the Cardigann health check show the cause through their existing
proxy-error paths.

### VPN (`Mydia.Vpn`, moved out of `Mydia.Downloads.BuiltIn`)

- `Mydia.Vpn.Supervisor` starts under the application when the `vpn`
  section is enabled, independent of the built-in client. It holds
  `Mydia.Vpn.Status`, the gate (today's `BuiltIn.Vpn`: control-server
  polling, port forwarding, the settings-hash wait) and `LeakCheck`. A config
  change replaces the tree, as `BuiltIn.Manager` does today.
- `Mydia.Vpn.Status` holds the `vpn` and `port` parts of today's
  `BuiltIn.Status` and broadcasts on its own PubSub topic. `BuiltIn.Status`
  keeps the `engine` part. Consumers (the admin rows, `ClientHealth`, health
  alert observations, the config API) read whichever they need.
- `VpnSettings` and `GluetunClient` move with it. `VpnSettings` reads the
  `vpn` section and `built_in_torrent.through_vpn`, and writes one more key
  to `settings.env`: `TUNNEL_TORRENTS=1|0`.
- The built-in `Engine` waits for the VPN gate (up, torrent leak check
  passed) only when the VPN is on and `through_vpn` is true. Otherwise it
  starts immediately and ignores VPN transitions. The forwarded port is used
  only when torrents are tunneled.

### Leak check

Run once per tunnel start, after gluetun reports `running`:

- **Torrent side** (only when torrents are tunneled): unchanged. The
  `torrent-curl` IP must equal gluetun's public IP and differ from Mydia's
  direct IP.
- **Proxy side** (always when the VPN is up): Mydia requests the
  metadata-relay IP echo endpoint through `127.0.0.1:8888` (tagged so it
  bypasses category routing) and directly. The proxied IP must equal
  gluetun's public IP and differ from the direct IP. When the direct request
  gets no answer (an ISP blocking the relay), a proxied IP equal to gluetun's
  public IP still passes, recorded as `{:ok, :direct_unreachable}` and logged
  as a warning; a proxied request with no answer stays unreachable.

Each side has its own result in `Mydia.Vpn.Status`. A failed torrent side
keeps the engine stopped, as today. A failed proxy side keeps `target: vpn`
requests failing with `:leak_detected`.

### Root side (`docker/vpn-preflight.sh`, Dockerfile)

- The preflight no longer skips gluetun when `MYDIA_TORRENT_ENABLED` is
  false.
- The Dockerfile adds group `mydia-vpn` next to `mydia-torrent`. The
  preflight's group checks cover both (exist, distinct, neither equal to
  mydia's gid).
- The loop's allowlist gains `TUNNEL_TORRENTS`. The loop sets
  `SPLIT_TUNNEL_GID` to `mydia-torrent`'s gid when it is `1` or unset and to
  `mydia-vpn`'s when it is `0`. `MYDIA_TORRENT_THROUGH_VPN` in the container
  environment takes precedence, like every other env-set field.
- Reserved gluetun variables gain `HTTPPROXY=on`,
  `HTTPPROXY_LISTENING_ADDRESS=127.0.0.1:8888` and `HTTPPROXY_STEALTH=on`.
  Setting them with the `MYDIA_VPN_` prefix shows the existing
  reserved-variable warning.

### Gluetun patch 0003

`vendor/gluetun/patches/0003-httpproxy-tunneled-dns.patch`: when
`SPLIT_TUNNEL_GID` is set, the HTTP proxy's dialers (CONNECT in `https.go`,
the transport used for plain HTTP in `http.go`) get a `net.Resolver` with
`PreferGo: true` whose `Dial` always connects to gluetun's DNS server on
`127.0.0.1:53`. Unset, behaviour is upstream's. A Go test asserts the
resolver wiring in split mode. `vendor/gluetun/README.md` documents the
patch and the reason.

## Transparency

New reasons, each with fix text, shown on the VPN row, fed into the
dashboard health warning, and logged at `error` on each transition:

| Reason | Shown as |
| --- | --- |
| `{:vpn_unavailable, reason}` | Requests that use the built-in VPN are paused until it reconnects (on the Proxy row and in indexer errors) |
| `:proxy_leak_detected` | Proxy leak check failed; requests that use the built-in VPN are refused |
| `:vpn_target_without_vpn` | Proxy target is the built-in VPN but the VPN is not configured (config validation) |
| `{:moved_config_key, old, new}` | `built_in_torrent.<old>` moved to `vpn.<new>` in the YAML file |

Existing VPN reasons (`:missing_net_admin`, `:missing_tun`, `:vpn_down`,
`:leak_detected`, port forwarding) move to the VPN row unchanged.

## UI

- **Admin, Settings, Network**: a new VPN row holds the form that lives on
  the built-in client's row today (provider, credentials, location, port
  forwarding, the compose snippet when capabilities are missing, status and
  public IP, the Experimental badge). The Proxy row gains a target selector
  (external URL or Built-in VPN, the latter offered only when the VPN is
  configured) and three category checkboxes (Indexers, Metadata, Other).
  The test button tests the selected target.
- **Admin, Download Clients**: the built-in client's row loses the VPN form
  and gains "Route torrent traffic through the VPN", shown when the VPN is
  configured, plus a link to the VPN row.
- Every field carries the existing source badges; env-set fields are
  read-only.

## Testing

- `Mydia.Net.Proxy.route/3`: category, toggle, bypass and target order;
  `:direct` always direct; untagged is `:other`; the VPN target refused
  while down or before the proxy leak check passes.
- `ProxyAdapter`: category carried across redirects; `VpnUnavailableError`
  returned without a connection attempt; existing #1437 tests unchanged.
- The call-site classification test.
- Config: the `vpn` section, `through_vpn`, the new `proxy` fields and env
  variables, `target: vpn` validation, the overlay key migration on SQLite
  and PostgreSQL, the moved-YAML-key warning.
- `Mydia.Vpn`: supervision without the built-in client; Status split; leak
  check sides against Bypass; `VpnSettings` writes `TUNNEL_TORRENTS`.
- `Engine`: starts without waiting when torrents are direct; waits when
  tunneled.
- Preflight: shell tests for gluetun starting with the built-in client off,
  the group selection, and the new reserved variables.
- LiveView: the VPN row, the Proxy row's target and categories, the
  built-in client's toggle.
- Go: patch 0003's resolver test.
- Docker smoke test, manual and documented in `vendor/gluetun/README.md`,
  with real VPN credentials: with `through_vpn: false` and `target: vpn`, an
  indexer request's public IP is the VPN's, rqbit's is the host's, and a
  `tcpdump` on the physical interface shows no DNS query for the indexer's
  hostname; with the tunnel interface deleted, indexer searches fail with
  the VPN reason and nothing reaches the indexer.

## Documentation

`docs/using/reference/environment-variables.md` (new variables, moved
section), `docs/using/reference/download-clients.md` (VPN no longer tied to
the built-in client, torrents-direct toggle), and the network settings page
docs gain a "Blocked indexers" how-to: VPN on, proxy target VPN, torrents
direct.
