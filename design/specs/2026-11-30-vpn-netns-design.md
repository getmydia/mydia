# Built-in VPN in its own network namespace

Status: approved design, 2026-11-30. Builds on
`design/specs/2026-11-04-builtin-torrent-vpn-design.md` and
`design/specs/2026-11-28-vpn-split-routing-design.md` (#1548). Leaves a seam
for the Mihomo engine requested in #1543.

## Goal

An operator who turns on the built-in VPN can run Mydia with host
networking, so remote access (iroh) keeps what host networking gives it:
the host's public IPv6 addresses, UPnP/PCP/NAT-PMP port mapping on the LAN
router, and a single NAT. Today the VPN forces Mydia into a container
network namespace, and p2p degrades to relay-only. The fix must not touch
the host's routes, rules, interfaces or firewall, and tunneled traffic must
still never leave outside the tunnel.

## Where Mydia stands

- The VPN is gluetun with three patches (`vendor/gluetun/patches/`): a split
  mode that marks sockets owned by `SPLIT_TUNNEL_GID` into a VPN routing
  table and kill-switches them in `mangle POSTROUTING`, and an HTTP proxy
  that resolves through gluetun's DNS. rqbit and `torrent-curl` are setgid
  `mydia-torrent`, which is how they land in the tunnel.
- Gluetun installs its rules, policy routes and (briefly, for OpenVPN) its
  pushed routes in whatever namespace it runs in, and listens on
  `127.0.0.1:8000` (control), `:8888` (HTTP proxy), `:9999` (health) and
  `127.0.0.1:53` (DNS). In the host namespace that would rewrite the host's
  networking and collide with host services.
- So operators run the container in its own network namespace. galactica
  moved there in its nixos commit `af8e1182` (podman default bridge,
  `network = null`).

### What that costs iroh (measured on galactica, 2026-11-30)

`Mydia.P2p.Server.network_stats/0` reports `relay_connected: true`,
`peer_connection_type: "none"`, no peers holding a direct path. Inside the
container:

- **No global IPv6.** The host has `2606:6d00:…` addresses; the container
  has link-local only. The usual direct path (IPv6 through a stateful
  firewall) is gone.
- **No port mapping.** iroh's portmapper (enabled in
  `native/mydia_p2p_core/Cargo.toml`) speaks to the default gateway, which
  is the host's `10.88.0.1`, not the router.
- **Two NATs.** podman's masquerade sits in front of the router's NAT, and
  `P2P_BIND_PORT` is unset, so the UDP port is random and unforwarded.

Gluetun is not filtering iroh inside the container: chain policies are
`ACCEPT` and only the split group is marked. The namespace is the problem.

## Decisions and why

- **The VPN gets its own network namespace inside the container.** Mydia's
  namespace (the host's, or a bridge) is left alone. The alternative,
  hardening patched gluetun to share the host namespace, was rejected: the
  kill switch would live in the host firewall, where a NixOS, firewalld or
  Docker reload flushes it silently, and `--gid-owner 65530` would match any
  host process that happens to hold that gid.
- **pasta links the netns to the outside.** It is userspace (Alpine
  `passt`), so it adds no veth, routes or masquerade rule to Mydia's
  namespace. A veth pair would be faster but needs a NAT rule in the host
  namespace in host mode, which is what this design exists to avoid.
- **`CAP_SYS_ADMIN` is required whenever the built-in VPN is on.** Creating
  a netns needs it: in a container with only `NET_ADMIN`, both `unshare -n`
  and `unshare -U -r -n` fail with `EPERM` (Docker's default seccomp gates
  them on `CAP_SYS_ADMIN`); with `--cap-add SYS_ADMIN`, `ip netns add`
  works. Verified 2026-11-30 with `alpine:3.23`. There is no fallback mode:
  an install without the capability gets a clear preflight error, not a
  second code path.
- **Upstream gluetun, unpatched.** The netns makes all three patches
  unnecessary: everything in the netns is tunneled, so there is no split to
  mark, and the proxy's system resolver already points at gluetun's DNS.
  gluetun is kept over vopono, raw `openvpn`/`wg`, or WireGuard-only
  configs because its provider server lists and port forwarding (PIA,
  Proton and others) are the part that is expensive to rebuild, and PIA's
  WireGuard needs an API handshake gluetun lacks, so OpenVPN stays.
- **Mydia owns the kill switch, not the engine.** An nft table inside the
  netns is the guarantee; gluetun is one engine behind a small boundary.
  This keeps the guarantee identical when a Mihomo engine (#1543) is added
  later, in its own spec.
- **rqbit is entered into the netns by a capability helper, still spawned
  by the BEAM.** `Mydia.Downloads.BuiltIn.Engine` keeps owning rqbit as an
  Erlang port (exit status, restarts, pid file), so nothing about its
  supervision changes.

## Architecture

```
container (host netns, or a bridge: same code)
├─ BEAM: mydia, iroh            sees the real network
├─ root loop (vpn-preflight)    creates netns "vpn", runs pasta and the engine
└─ netns "vpn"
   ├─ nft table mydia_vpn       the kill switch, loaded before any engine
   ├─ pasta link                userspace path to the outer namespace
   ├─ gluetun                   the engine (root)
   └─ rqbit, torrent-curl       via vpn-exec, as user mydia
```

### Netns lifecycle (`docker/vpn-preflight.sh`)

When the VPN is wanted, the root loop:

1. `ip netns add vpn` (skipped if it exists from a previous loop pass).
2. Writes `/etc/netns/vpn/resolv.conf` with `nameserver 127.0.0.1`
   (gluetun's DNS inside the netns).
3. Loads the kill switch table (below).
4. Starts `pasta --config-net --netns /run/netns/vpn` with no automatic
   port forwarding (`-T none -U none` and no inbound ports other than the
   loopback forwards listed under "Reaching services inside"), and
   `--no-map-gw`, so the gateway address does not lead to the outer
   host's loopback. `--host-lo-to-ns-lo` makes those loopback forwards land
   on the namespace's loopback (by default pasta delivers them to the
   interface address, where nothing listens), and `--runas 0` keeps pasta
   root (dropping to nobody, its default, leaves it unable to join a
   namespace owned by the container's user namespace). pasta copies
   the outer addresses and routes, IPv6 included, into the netns.
5. Starts the engine with `ip netns exec vpn`, which also bind-mounts the
   netns `resolv.conf`.

When the VPN is turned off, the loop stops the engine, then pasta, then
deletes the netns. A restart of the engine leaves the netns, pasta and the
nft table in place.

### Kill switch

An `inet` nft table `mydia_vpn` inside the netns, so it covers IPv4 and
IPv6 and exists nowhere else:

- **output:** policy drop. Accept `oif lo`, accept the tunnel interface
  (`tun*`, `wg*`), accept the pasta interface only for `meta skuid 0` and
  gluetun's WireGuard mark (below).
  The engine is the only root process in the netns: `vpn-exec` children
  run as `mydia`, and pasta's own sockets belong to the outer namespace.
- **input:** policy drop. Accept `iif lo`, established and related, and new
  connections on the tunnel interface (the provider's forwarded port;
  nothing else in the netns listens on a non-loopback address).

The table is loaded before the engine starts and stays across engine
restarts, so a crashed or restarting gluetun fails closed. With PIA's
IPv4-only OpenVPN, rqbit's IPv6 is dropped rather than sent direct.

Both firewalls apply inside the netns. gluetun's own firewall stays on, and
an operator setting cannot turn it off: it covers gluetun's root traffic
(the HTTP proxy, DNS over TLS, the server-list updater), which our table
lets out on the pasta link, and it fails closed when the tunnel is down by
allowing only loopback, the tunnel and the VPN endpoint. Ours covers
everything else and survives engine restarts. Kernel WireGuard's
encapsulated UDP has no owning socket, so `meta skuid 0` never matches it;
the output chain also accepts gluetun's WireGuard fwmark (51820, `0xca6c`),
which only a process with `CAP_NET_ADMIN` can set.

### Engine boundary

The root loop has two functions per engine, `engine_start` and
`engine_stop`, plus the engine's environment. Only gluetun exists in this
spec. Its environment keeps today's allowlist and `env -i` construction,
drops `SPLIT_TUNNEL_GID`, and sets its control and proxy listeners to the
configured ports below.

### Reaching services inside

pasta forwards loopback TCP ports from the outer namespace into the
netns's loopback, inner and outer port numbers equal:

| Service | Setting | Env override | Default |
| --- | --- | --- | --- |
| gluetun control server | `vpn.control_port` | `MYDIA_VPN_CONTROL_PORT` | 47800 |
| gluetun HTTP proxy (`:vpn` target) | `vpn.proxy_port` | `MYDIA_VPN_PROXY_PORT` | 47801 |
| rqbit HTTP API, when tunneled | `built_in_torrent.api_port` | `MYDIA_TORRENT_API_PORT` | 3030 (unchanged) |

The defaults are moved off 8000 and 8888, which collide with common host
services once the container shares the host namespace. gluetun's health
server and DNS are not forwarded. The ports reach the root loop through the
settings file, like the rest of the VPN settings, and are validated as
integers in 1..65535 there.

### `vpn-exec`

A small static binary, built in the Dockerfile, installed
`root:mydia 0750` with file capability `cap_sys_admin+ep`. Given an
allowlisted program name (`rqbit`, `torrent-curl`) and its arguments it:

1. opens `/run/netns/vpn` and calls `setns(CLONE_NEWNET)`;
2. `unshare(CLONE_NEWNS)`, makes mounts private and bind-mounts
   `/etc/netns/vpn/resolv.conf` over `/etc/resolv.conf`;
3. clears the ambient set, then the inheritable, permitted and effective
   sets, and sets `PR_SET_NO_NEW_PRIVS`. The bounding set is left as is:
   dropping it would need `CAP_SETPCAP` (another `cap_add` where all caps
   are dropped), and with the other sets empty and no-new-privs set,
   nothing can regain a capability through it;
4. execs the program by absolute path.

It refuses any other program name, and exits non-zero without exec when
the netns is missing, so rqbit cannot start direct by accident. Like the
setgid binaries it replaces, file capabilities need `no-new-privileges`
off for the container.

When torrents are not tunneled (`built_in_torrent.through_vpn` false),
rqbit is spawned exactly as it would be without a VPN.

## Elixir changes

- `Mydia.Vpn.Config` / the `vpn` config section gain `control_port` and
  `proxy_port`. `Mydia.Net.Proxy`'s `:vpn` target, `Mydia.Vpn.LeakCheck`'s
  proxy side and `Mydia.Vpn.GluetunClient`'s base URL read them instead of
  the hardcoded `127.0.0.1:8888` and `:8000`.
- `Mydia.Vpn.SettingsFile` writes the two ports. `TUNNEL_TORRENTS` stays and
  now means "rqbit runs inside the netns".
- `Mydia.Downloads.BuiltIn.Engine` spawns `vpn-exec rqbit …` when torrents
  are tunneled; `Engine.args/4` is unchanged. The torrent side of
  `LeakCheck` runs `vpn-exec torrent-curl`.
- `Mydia.Vpn.Preflight` surfaces the new checks below.

## Removed

- `vendor/gluetun/patches/` (all three) and the patched build; the
  Dockerfile builds or copies upstream gluetun at the pinned version.
- The `mydia-torrent` and `mydia-vpn` groups, the setgid bits on rqbit and
  `torrent-curl`, the PGID guard for those gids in
  `docker-entrypoint-prod.sh`, and `drop_stale_split_mark` /
  `bad_split_groups` / `split_gid` in `docker/vpn-preflight.sh`.

## Failures

- **No `CAP_SYS_ADMIN`.** Preflight probes `ip netns add` with a throwaway
  name and writes `sys_admin=missing` to `/config/gluetun/preflight`, next
  to today's `net_admin` and `tun` keys. The old `split_group` key and its
  `:split_group_missing` reason are removed. `Mydia.Vpn.Preflight.blocking_reason/1`
  returns `:missing_sys_admin`, which `Mydia.Vpn.Status` reports like
  `:missing_net_admin`. `Mydia.Vpn.Gate` keeps tunneled torrents and `:vpn`
  routing blocked, as it does for any VPN that is not up. Mydia otherwise
  boots normally.
- **No pasta.** Same path: `pasta=missing`, `:missing_pasta`. This can only
  happen with a broken image, and the message says to recreate the container.

### The fatal error banner

A capability error is fatal to the VPN and cannot clear without
recreating the container, so it must show in the health alert banner
(`<.health_alert_banner>` in `Layouts`, fed by `Mydia.Health.Alerts`):

- `Mydia.Vpn.Status.describe_known(:missing_sys_admin)` names the fix in
  copy-pasteable form: "The built-in VPN now needs the SYS_ADMIN
  capability. Add `SYS_ADMIN` under `cap_add` (next to `NET_ADMIN`), or
  pass `--cap-add SYS_ADMIN`, then recreate the container. Torrents that go
  through the VPN are stopped until then." `:missing_pasta` gets its own
  sentence.
- Today the alert reaches the banner through `vpn_down` or
  `built_in_blocked` in `Mydia.Health.Alerts.Observations`, so the detail
  text flows through with no new alert kind.
- **No grace period for capability errors.** `Mydia.Health.Alerts.Evaluator`
  raises an alert only after 10 minutes of failing, which suits outages
  that recover. An observation gains an optional `immediate: true`, and
  the evaluator raises it on first sight. `Observations` sets it when the
  blocking reason is one of the preflight reasons (`:missing_net_admin`,
  `:missing_tun`, `:missing_sys_admin`, `:missing_pasta`). The clear window
  is unchanged.
- With the VPN disabled no preflight reason is reported, so installs that
  never turned the VPN on see nothing.
- **Engine crash.** The nft table is untouched, so nothing in the netns has
  a route out but the dead tunnel; the loop restarts the engine as today.
- **pasta exits.** The engine loses its upstream and the tunnel drops;
  the loop restarts pasta before the engine. Nothing leaks because the nft
  table still allows only the tunnel.
- **Netns left over from a previous container.** Not possible across
  container recreation (the mount lives in the container's mount
  namespace); within one container the loop reuses or recreates it.

## Migration

A clean break. An install upgraded without `CAP_SYS_ADMIN` sees the
preflight message and keeps tunneled traffic blocked; nothing leaks and
nothing else breaks. Bridge networking keeps working, so operators can add
the capability first and switch to host networking when they like.

- Docs, compose and env examples: `network_mode: host` recommended with the
  built-in VPN, `cap_add: [NET_ADMIN, SYS_ADMIN]`, `/dev/net/tun`, and the
  two new port variables in `docs/using/reference/environment-variables.md`.
- galactica's deployment (host network, the capability, dropping the
  resolv.conf and garage-proxy workarounds) lives in the separate nixos
  repository and is not part of this work.

### Release notes

This is the release's most important upgrade note, and it must be the
first thing a reader sees. The release that ships it (GitHub release body
and `priv/changelog/<version>.md`, the in-app changelog banner) opens with
this, above every feature section and repeated under "Upgrade notes":

> **Action required if you use the built-in VPN:** add the `SYS_ADMIN`
> capability (`cap_add: [NET_ADMIN, SYS_ADMIN]`) and recreate the
> container. Without it the VPN stays off and torrents that go through it
> are stopped; Mydia shows a banner until it is fixed. In exchange you can
> now run Mydia with `network_mode: host` and the VPN together, which
> brings back direct remote-access connections. The VPN's control and proxy
> ports moved from 8000/8888 to 47800/47801 (`MYDIA_VPN_CONTROL_PORT`,
> `MYDIA_VPN_PROXY_PORT`). With `network_mode: host`, ports 47800 and
> 47801 (and 3030 while torrents go through the VPN) must be free on the
> host's loopback. Keep `no-new-privileges` off; with `cap_drop: ALL` and a
> custom `PUID` or `PGID`, also add `SETFCAP`. Mydia must not run as root
> (`PUID=0`) with the VPN. The old
> `sysctls: net.ipv4.conf.all.src_valid_mark=1` line is no longer needed and
> can be removed, and `MYDIA_VPN_FIREWALL*` overrides other than
> `MYDIA_VPN_FIREWALL_VPN_INPUT_PORTS` are now ignored. Installs that never
> enabled the VPN need no change.

The PR description carries the same block under a "Release note" heading,
so whoever writes the release finds it.

## Testing

- `test/mydia/vpn/preflight_script_test.exs`: netns setup and teardown
  order, engine restart leaving the netns and nft table in place, the
  `CAP_SYS_ADMIN` and pasta checks, port validation.
- Elixir unit tests: configurable ports in `Net.Proxy`, `LeakCheck` and
  `GluetunClient`; `Engine` argv with and without `vpn-exec`;
  `Preflight` parsing `sys_admin` and `pasta`.
- Banner: an `Evaluator` test that an `immediate: true` observation raises
  on first evaluation and still respects the clear window; an
  `Observations` test that `:missing_sys_admin` yields an immediate alert
  with the `cap_add` fix text; a LiveView test that the banner renders it.
- `vpn-exec`: unit tests for the allowlist and for refusing to exec when
  the netns is missing.
- A new CI job runs the built image with `--network host --cap-add
  NET_ADMIN --cap-add SYS_ADMIN --device /dev/net/tun` and the VPN enabled
  but **no provider credentials**, so the engine never connects. It
  asserts that `vpn-exec torrent-curl` cannot reach the internet over IPv4
  or IPv6, that the BEAM can, and that the host's routes, `ip rule` and nft
  ruleset are byte-identical before and after. That exercises the kill
  switch without a VPN account.
- Manual, on galactica with PIA after the nixos change: rqbit's public IP
  is the VPN's, the forwarded port reaches rqbit, and
  `peer_connection_type` reaches `direct` for a paired player.
