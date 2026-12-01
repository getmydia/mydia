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
  them on `CAP_SYS_ADMIN`); with `--cap-add SYS_ADMIN`, `unshare -n`
  works. Verified 2026-11-30 with `alpine:3.23`. There is no fallback mode:
  an install without the capability gets a clear preflight error, not a
  second code path.
- **No mounts, anywhere.** Docker's default AppArmor profile
  (`docker-default`, enforced on Ubuntu and Debian hosts and on GitHub's
  `ubuntu-latest` runners) denies every mount and `pivot_root`, with
  `CAP_SYS_ADMIN` or without. The first CI run on such a runner failed at
  `ip netns add` (`mount --make-shared /var/run/netns failed: Permission
  denied`). So nothing in the VPN path mounts: no `ip netns add` (a bind
  mount of nsfs), no `ip netns exec` (a `/sys` remount and a `resolv.conf`
  bind), no private mount namespace in `vpn-exec`, no `/proc/sys` remount.
  See "Netns lifecycle" for what replaces each. The alternative,
  asking operators for `apparmor=unconfined` or a custom profile, would be
  configuration they should not need.
- **Upstream gluetun, with one small patch.** The netns makes all three
  split-mode patches unnecessary: everything in the netns is tunneled, so
  there is no split to mark, and every DNS query in the netns is redirected
  to gluetun's resolver. One new patch remains (`vendor/gluetun/`): gluetun
  rewrites `/etc/resolv.conf`, and without a mount namespace that file is
  the container's, so the patch lets the loop point the write at a
  root-private file instead.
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
├─ root loop (vpn-preflight)    creates the VPN netns, runs pasta and the engine
└─ VPN netns (no name, no mount)
   ├─ vpn-netns-hold            root holder (no caps) + mydia holder
   ├─ nft table mydia_vpn       the kill switch and DNS redirect, before any engine
   ├─ pasta link                userspace path to the outer namespace
   ├─ gluetun                   the engine (root)
   └─ rqbit, curl, ip           via vpn-exec, as user mydia
```

### Netns lifecycle (`docker/vpn-preflight.sh`)

The namespace has no name and no mount. It lives as long as a process is
in it, and `vpn-netns-hold` (`docker/vpn-netns-hold.c`, installed `0700
root`) is that process, twice over:

- It calls `unshare(CLONE_NEWNET)` (a syscall, not a mount), then forks.
- The child drops to user mydia, marks itself dumpable again (a uid change
  clears that) and sleeps: the **mydia holder**. vpn-exec enters through
  its `/proc/<pid>/ns/net`.
- The parent prints the child's pid, clears every capability set and
  sleeps: the **root holder**. Root's tools enter through its
  `/proc/<pid>/ns/net`.

Two holders, because opening another process's `/proc/<pid>/ns/net` is a
ptrace read check: the opener needs the target's uid and every capability
the target has, or `CAP_SYS_PTRACE`, which no container has by default
(verified: root cannot open a mydia holder's path, and pasta, which drops
most capabilities before opening the path, cannot open one held by a root
process that kept the container's set). A root holder with no capabilities
passes every root opener's check. The root holder never reaps the mydia
holder, and the mydia holder dies with it (`PR_SET_PDEATHSIG`).

The loop publishes the mydia holder's path as the symlink
`/run/mydia-netns/vpn` (directory root-owned, `0755`, never under
`/config`), replaced with a rename. vpn-exec opens that fixed path.

When the VPN is wanted, the root loop:

1. Starts `vpn-netns-hold <mydia uid> <mydia gid>` and waits up to 5 seconds
   for the mydia holder's pid. It then checks that both holders share one
   namespace that is not the loop's: root reads its holder's namespace id,
   mydia reads its own. Any failure is a setup failure.
2. Loads the kill switch table (below) with
   `nsenter --net=/proc/<root holder>/ns/net nft -f -`.
3. Publishes the symlink. vpn-exec finds no namespace until the kill switch
   is in it.
4. Starts `pasta --config-net --netns /proc/<root holder>/ns/net
   --no-netns-quit -I mydia0` with no automatic
   port forwarding (`-T none -U none` and no inbound ports other than the
   loopback forwards listed under "Reaching services inside"), and
   `--no-map-gw`, so the gateway address does not lead to the outer
   host's loopback. `--host-lo-to-ns-lo` makes those loopback forwards land
   on the namespace's loopback (by default pasta delivers them to the
   interface address, where nothing listens), and `--runas 0` keeps pasta
   root (dropping to nobody, its default, leaves it unable to join a
   namespace owned by the container's user namespace). pasta copies
   the outer addresses and routes, IPv6 included, into the netns.
   `--no-netns-quit` because pasta would otherwise watch the path's
   directory to exit with the namespace; the loop stops it itself.
5. Starts the engine with `nsenter --net=/proc/<root holder>/ns/net`, which
   enters the network namespace only (no mount namespace, no fork, the
   environment kept).

When the VPN is turned off, the loop stops the engine, then pasta, then
removes the symlink and kills the root holder (which takes the mydia holder
with it); the namespace, and its nft table, goes when nothing is left in
it. A vpn-exec child still running (rqbit) keeps it, kill switch included,
until it exits. A restart of the engine leaves the netns, pasta and the nft
table in place. Every pass, the loop checks both holders: if either is gone
(a zombie counts as gone) it tears everything down and the next pass
rebuilds it on a new namespace.

`vpn-netns-hold` prints the mydia holder's pid only after both holders
are prepared (the child reports on a pipe once its uid change and
dumpable flag are done, the parent then clears its own capabilities), so
the loop's same-namespace check never races the child's setup.

A rebuild must not strand rqbit, which the BEAM owns, in the old
namespace: gluetun can be back before the gate notices, on the same
addresses and port, and an identical start would leave rqbit where it is.
`Mydia.Vpn.Gate` therefore reads the namespace identity (device and inode
behind `/run/mydia-netns/vpn`) on every poll. A changed identity is a
reconnect: one connecting poll (torrents stopped, proxy unready), then a
fresh leak check. The identity is part of the up status, and
`Engine.start_engine/4` treats a new one like a new port and restarts
rqbit. An unreadable identity counts as connecting.

pasta logs to `/config/gluetun/pasta.log`, rotated like `gluetun.log`
before each pasta start. pasta outlives gluetun's restarts, so sharing
`gluetun.log`, which rotates before each gluetun start, would leave
pasta's writer appending to the rotated-away file.

#### Sysctls

None are set. `/proc/sys` is read-only in a container and remounting it
is a mount. A new namespace copies its IPv4 conf from the host's initial
namespace (`net.core.devconf_inherit_init_net=0`, the kernel default),
never from the container's, so a compose `sysctls:` entry does not reach
it. That matters for WireGuard: its encrypted return traffic arrives on
pasta's link while the unmarked reverse route points at the tunnel, which
passes a reverse-path filter that is off (the kernel's default) or loose
(systemd's default, 2), and fails a strict one (1) unless
`src_valid_mark=1`. A host with strict `rp_filter` needs
`net.ipv4.conf.all.src_valid_mark=1` set on the host. The preflight's
`src_valid_mark` key stays informational, and the e2e prints the values the
namespace got.

### Kill switch

An `inet` nft table `mydia_vpn` inside the netns, so it covers IPv4 and
IPv6 and exists nowhere else:

- **output:** policy drop. Accept `oif lo`, accept the tunnel interface
  (`tun*`, `wg*`), accept the pasta interface only for `meta skuid 0` and
  gluetun's WireGuard mark (below). pasta names its link after the outer
  interface unless told otherwise, and on a host whose default route is its
  own `wg0` or `tun0` that name would match the tunnel globs and open the
  link to everyone; `-I mydia0` names it outside them, and
  `MYDIA_VPN_VPN_INTERFACE=mydia0` is never written into the rules.
  The engine is the only root process in the netns: `vpn-exec` children
  run as `mydia`, and pasta's own sockets belong to the outer namespace.
- **input:** policy drop. Accept `iif lo`, established and related, and new
  connections on the tunnel interface (the provider's forwarded port;
  nothing else in the netns listens on a non-loopback address).

The table is loaded before the engine starts and stays across engine
restarts, so a crashed or restarting gluetun fails closed. With PIA's
IPv4-only OpenVPN, rqbit's IPv6 is dropped rather than sent direct.

- **dns** (nat, output, `dstnat`): every IPv4 UDP or TCP query to port 53
  not made by root is rewritten to `127.0.0.1:53`, gluetun's resolver.
  Without a mount the netns shares the container's `/etc/resolv.conf`, which
  names `127.0.0.53` (systemd-resolved under host networking), `127.0.0.11`
  (a Docker bridge) or a LAN resolver; the redirect makes that irrelevant.
  Root is exempt because root is gluetun, whose own upstream queries must
  not loop back to itself. NAT runs before the filter, but the filter still
  sees the interface the query was first routed to (`state->out` is fixed at
  the hook), so a query rewritten from a LAN resolver matches no `oifname`
  rule. The output chain therefore accepts exactly the rewritten queries
  (`ip daddr 127.0.0.1`, port 53, `ct status dnat`), which go nowhere but
  the loopback. gluetun's firewall drops them for the same reason, so the
  image installs `/iptables/post-rules.txt`
  (`docker/vpn-gluetun-post-rules.txt`), which gluetun runs after its own
  rules, with the same two exceptions. IPv6 queries are not rewritten
  (gluetun's resolver listens on IPv4) and stay dropped for everyone but
  root, so a resolver configured by IPv6 alone fails closed.

gluetun itself would write `/etc/resolv.conf` (at startup and when its DNS
server comes up), which without a mount namespace is the container's file,
breaking Mydia's own DNS outside the netns. `DNS_KEEP_NAMESERVER=on`, the
only upstream switch that skips the write, also keeps the DNS server from
starting. `vendor/gluetun/patches/0001` reads the path from
`DNS_RESOLV_CONF_PATH`, which the loop sets to `/run/mydia-vpn/resolv.conf`
(root-private, read by nothing), with `DNS_KEEP_NAMESERVER=off`; both are
reserved values the operator cannot override.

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
integers in 1..65535 there. `MYDIA_VPN_CONTROL_PORT` and
`MYDIA_VPN_PROXY_PORT` are trimmed as Mydia's `VpnEnv` trims them (blank
means unset). Ports that collide (control and proxy, or either with the API
port while torrents are tunneled) start neither pasta nor gluetun; the loop
logs which two collide, once.

A tunneled rqbit runs with no capabilities in a namespace that keeps the
kernel's unprivileged port floor of 1024 (lowering it is a `/proc/sys`
write, so a mount), so it cannot bind below 1024. `BuiltIn.Config` keeps a
tunneled client whose listen or API port is below 1024 off with
`{:tunneled_low_port, port, api_port}`, which the admin panel shows as the
reason ("With torrents going through the VPN, the built-in client's ports
must be 1024 or higher") and the manager logs. A direct client is
unchanged. A provider-forwarded port below 1024 is never handed to the
engine: the gate treats it as a failed forward
(`{:failed, {:port_forward_failed, "...port 443, below 1024..."}, last}`,
logged), keeping the last forwarded port or the static one.

gluetun starts only once both copies of the HTTP proxy's credentials (root's
and Mydia's, read back as mydia) exist and match; otherwise the loop logs it
and retries on the next pass. The loop's log writers are reaped with a
bounded wait (5 seconds, re-poking the FIFO), so a writer that missed its
FIFO cannot hang the loop.

### `vpn-exec`

A small static binary, built in the Dockerfile, installed
`root:mydia 0750` with file capability `cap_sys_admin+ep`. Given an
allowlisted program name (`rqbit`, `curl`, `ip`) and its arguments it:

1. opens `/run/mydia-netns/vpn`, a path compiled in and never taken from
   the caller, and calls `setns(CLONE_NEWNET)`. The symlink leads to the
   mydia holder's `/proc/<pid>/ns/net`, which vpn-exec (uid mydia, holding
   only `cap_sys_admin`) passes the ptrace check for;
2. clears the ambient set, then the inheritable, permitted and effective
   sets, and sets `PR_SET_NO_NEW_PRIVS`. The bounding set is left as is:
   dropping it would need `CAP_SETPCAP` (another `cap_add` where all caps
   are dropped), and with the other sets empty and no-new-privs set,
   nothing can regain a capability through it;
3. execs the program by absolute path.

It mounts nothing: no private mount namespace and no `resolv.conf` bind,
which AppArmor would deny; DNS reaches gluetun through the kill switch's
redirect instead. It refuses any other program name, and exits 1 without
exec when the path cannot be opened or entered, so rqbit cannot start
direct by accident. Like the setgid binaries it replaces, file capabilities
need `no-new-privileges` off for the container.

The mydia holder is mydia's own process, so a compromised (or careless)
Mydia can kill it. That fails closed: the root holder never reaps it, so it
stays a zombie, whose `/proc/<pid>/ns/net` no longer opens and whose pid
cannot be reused while the root holder lives. New vpn-exec calls exit 1, a
running rqbit keeps the namespace and its kill switch, and the loop rebuilds
the namespace on its next pass. Mydia cannot kill the root holder or change
the symlink.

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

- The three split-mode patches in `vendor/gluetun/patches/`; the
  Dockerfile builds upstream gluetun at the pinned version with only the
  `resolv.conf` path patch (see "Kill switch").
- The `mydia-torrent` and `mydia-vpn` groups, the setgid bits on rqbit and
  `torrent-curl`, the PGID guard for those gids in
  `docker-entrypoint-prod.sh`, and `drop_stale_split_mark` /
  `bad_split_groups` / `split_gid` in `docker/vpn-preflight.sh`.

## Failures

- **No `CAP_SYS_ADMIN`.** Preflight checks the `CapEff` bit and probes
  `unshare -n true` (a throwaway namespace, no mount, so AppArmor does not
  turn it into a false alarm) and writes `sys_admin=missing` to
  `/config/gluetun/preflight`, next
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
  is unchanged. An alert raised that way stays raised (the entry latches
  it) until the entry completes the clear window, even if later
  observations under the same key are not immediate.
- With the VPN disabled no preflight reason is reported, so installs that
  never turned the VPN on see nothing.
- **Engine crash.** The nft table is untouched, so nothing in the netns has
  a route out but the dead tunnel; the loop restarts the engine as today.
- **pasta exits.** The engine loses its upstream and the tunnel drops;
  the loop restarts pasta before the engine. Nothing leaks because the nft
  table still allows only the tunnel.
- **Netns left over from a previous container.** Not possible: the
  namespace lives only as long as its holders, which die with the
  container, and the loop removes a stale symlink at boot.
- **A holder dies.** See "vpn-exec": new entries fail closed, the loop
  tears down and rebuilds.
- **Setup fails** (no holder, holders in the wrong namespace, nft refusing
  the table): the loop kills the holders, logs "Could not set up the VPN
  network namespace and its kill switch" and retries; pasta and gluetun
  never start without the table.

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
> custom `PUID` or `PGID`, also add `SETFCAP`, and with `cap_drop: ALL`
> also add `NET_BIND_SERVICE` (the VPN's DNS resolver listens on port 53).
> While torrents go through the VPN, the built-in client's ports must be
> 1024 or higher. Mydia must not run as root (`PUID=0`) with the VPN. The
> old `sysctls: net.ipv4.conf.all.src_valid_mark=1` line is no longer
> needed and can be removed, and `MYDIA_VPN_FIREWALL*` overrides other than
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
  asserts that `vpn-exec curl` cannot reach the internet over IPv4
  or IPv6, that the BEAM can, and that the host's routes, `ip rule` and nft
  ruleset are byte-identical before and after. That exercises the kill
  switch without a VPN account. It runs on `ubuntu-latest` under Docker's
  default seccomp and AppArmor profiles and prints the AppArmor
  confinement first, so its log proves `docker-default (enforce)`; a machine
  without AppArmor cannot stand in for it. It also asserts that mydia's DNS
  to a loopback and an off-link resolver, over UDP and TCP, lands on
  `127.0.0.1:53` with and without gluetun's firewall, that gluetun leaves
  `/etc/resolv.conf` unchanged, that the container's mount table is
  unchanged, and that a mydia holder killed by mydia makes vpn-exec exit 1
  while mydia cannot kill the root holder. It adds `NET_BIND_SERVICE` (in
  Docker's default set) because gluetun's resolver binds port 53, and the
  DNS checks listen there in its place.
- Manual, on galactica with PIA after the nixos change: rqbit's public IP
  is the VPN's, the forwarded port reaches rqbit, and
  `peer_connection_type` reaches `direct` for a paired player.
