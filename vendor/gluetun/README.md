# gluetun, patched

The built-in VPN runs gluetun inside its own network namespace
(`docker/vpn-preflight.sh`). The Dockerfile's `gluetun` stage builds it from
the upstream tag in `VERSION` with the patches in `patches/` applied by
`git am`.

## 0001: the resolv.conf path

gluetun points `/etc/resolv.conf` at its own DNS server: at startup (a
plaintext upstream) and again once that server runs. The namespace is
entered with `setns` alone, with no mount namespace of its own, because
Docker's default AppArmor profile denies every mount, the bind mount
`ip netns exec` makes over `/etc/resolv.conf` included. So the file gluetun
would write is the container's, shared with Mydia and everything else
outside the namespace, where `127.0.0.1:53` is nothing (or the host's own
resolver, under host networking).

`0001` reads the path from `DNS_RESOLV_CONF_PATH`, keeping
`/etc/resolv.conf` when it is unset. The loop sets it to
`/run/mydia-vpn/resolv.conf`, a root-private file nothing reads. Programs in
the namespace reach gluetun's resolver whatever `/etc/resolv.conf` says:
the namespace's nft table redirects their port 53 traffic to
`127.0.0.1:53`. `DNS_KEEP_NAMESERVER=on`, the only upstream switch that
skips the write, also keeps gluetun's DNS server from starting, so it is no
substitute.

`docker/vpn-netns-e2e.sh` (CI job `Docker / VPN netns e2e`) fails if
gluetun changes `/etc/resolv.conf`.

Drop it when upstream gluetun can run its DNS server without writing
`/etc/resolv.conf`.

## 0002: public IP lookups after a ban

Upstream commit `769ca760` (#3506), unchanged. In v3.41.3 the public IP
fetcher indexes its fetchers by the count it has started rather than the one
it is iterating over, so once the first one (ipinfo) is banned no fetcher
runs at all. Every lookup then fails at once with
`all fetchers failed: %!w(<nil>)`. A fetcher is banned for 30 days on a 429
(ipinfo also on a 403), held in memory until gluetun restarts, and gluetun
only looks the address up when the tunnel comes up. A tunnel that keeps
reconnecting therefore rate-limits ipinfo and leaves gluetun reporting
`running` with no public IP, which `Mydia.Vpn.Gate` correctly reads as
connecting: torrents stay stopped while the tunnel works. With the fix the
other fetchers (cloudflare, ifconfigco, ip2location) still answer.

The patch carries upstream's tests, which need `go.uber.org/mock`, absent
from v3.41.3's `go.mod`. The image only runs `go build`, which skips them;
to run them, `go get go.uber.org/mock` in the patched clone first.

Drop it when `VERSION` names a tag that contains `769ca760`
(`git merge-base --is-ancestor 769ca760 <tag>`). v3.41.4-rc2 does not.

## 0003: a rejected PIA port signature

gluetun saves the port forward data PIA signs and reuses it for the two
months it is valid. When the gateway answers `401 "bad signature"` to
binding it, v3.41.3 fails the VPN but keeps the file, so every restart reads
the same data back and fails again: the tunnel never stays up, and torrents
stay stopped until the container is recreated. The patch removes the file on
a 401, so the next attempt asks for a new port. Other failures (a timeout, a
5xx) keep it, because the port is still ours.

Not sent upstream. Drop it when upstream stops reusing rejected data.

## Updating

Set `VERSION` to the new tag, refresh `Mydia.Vpn.Providers` (its test
fails otherwise), then rebase: clone at the tag,
`git am vendor/gluetun/patches/*.patch`, fix any conflict, and regenerate
with `git format-patch --zero-commit -o vendor/gluetun/patches <tag>`.
