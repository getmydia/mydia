# gluetun, patched

The built-in VPN runs gluetun inside its own network namespace
(`docker/vpn-preflight.sh`). The Dockerfile's `gluetun` stage builds it from
the upstream tag in `VERSION` with the patches in `patches/` applied by
`git am`.

## Why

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

## When to drop it

When upstream gluetun can run its DNS server without writing
`/etc/resolv.conf`.

## Updating

Set `VERSION` to the new tag, refresh `Mydia.Vpn.Providers` (its test
fails otherwise), then rebase: clone at the tag,
`git am vendor/gluetun/patches/*.patch`, fix any conflict, and regenerate
with `git format-patch --zero-commit -o vendor/gluetun/patches <tag>`.
