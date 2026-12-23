# Changing the iroh-relay image

Read this before touching `image:` in `deployment.yaml`.

## Verify with real traffic, not --version

A `--version` check and a plain boot test both pass on an image that will
CrashLoopBackOff in production, because `iroh-relay` only panics once a packet
arrives. A container that has not yet received one looks perfectly healthy.

Use `verify-image.sh <image@digest>` in this directory. It boots the candidate
against the real `config.toml` extracted from `configmap.yaml`, sends UDP
datagrams at the QUIC and STUN listeners, and exits non-zero if the container
dies. It takes about 10 seconds.

## v1.0.3 is held back and must not be re-attempted blind

Rolled out 2026-08-19, went straight into CrashLoopBackOff, rolled back within
about 2 minutes:

```text
thread 'tokio-rt-worker' panicked at noq-udp-1.1.0/src/cmsg/mod.rs:81:5:
assertion failed: align_of::<T>() <= align_of::<C>()
```

This is n0-computer/noq#774, closed 2026-07-29. `noq-udp` panics on the first
received packet on any musl target: musl declares `cmsghdr` as align 4 and glibc
as align 8, while the `SCM_TIMESTAMPNS` arm decodes a `libc::timespec` of align 8.
`SO_TIMESTAMPNS` is set unconditionally on Linux, so it is deterministic rather
than data-dependent. The published relay image is a static musl build, and the
v1.0.3 image was built 2026-07-20, nine days before the fix.

Only iroh 1.0.3 moved to `noq ^1.1.0`; 1.0.1 and 1.0.2 are on `noq ^1.0.1`. So
v1.0.2 is the highest unaffected relay image, and it passes `verify-image.sh`.
Before trying v1.0.4 or later, confirm its image carries noq-udp 1.1.1 or newer.
That guidance is superseded: see "v1.4.0 is the next target" below.

Mydia's own crates are not affected, since all three `Cargo.lock` files already
resolve `noq-udp 1.4.0`. This is purely a property of the prebuilt relay image,
so do not change anything in `native/` or `player/rust/` in response to it.

## v1.7.0 (2026-12-10)

Both relays move from v1.6.0 to v1.7.0 alongside the iroh 1.7.0 bump in
`crates/shared/mydia_p2p_core`, after `verify-image.sh` passed against the
multi-platform digest. cae1-2 (basestar) went first, from the nixos repo, and
both iroh 1.6 and 1.7 clients took it as their home relay afterwards. cae1-1
rolls when this directory merges.

v1.7.0 prefers the post-quantum hybrid key exchange X25519MLKEM768 on every TLS
connection, and still offers plain X25519, so pre-1.7 clients connect as
before. It also carries noq's fix for a rejected two-packet handshake that left
the client waiting out its idle timeout, which matters now that every hybrid
ClientHello spans two packets. No config changes.

The two relays get there differently. cae1-1 terminates TLS in the relay
itself, so it negotiated plain X25519 until this image. On cae1-2 Caddy
terminates TLS and already negotiated X25519MLKEM768 before the bump. To check
either one:

```bash
echo | openssl s_client -connect cae1-1.relay.mydia.dev:443 \
  -servername cae1-1.relay.mydia.dev -groups X25519MLKEM768:X25519 -brief 2>&1 \
  | grep -i 'group\|temp key'
```

OpenSSL 3.5 or newer prints `Negotiated TLS1.3 group: X25519MLKEM768`. An older
relay answers `Peer Temp Key: X25519`.

## v1.6.0 (2026-12-03)

Both relays moved from v1.5.0 to v1.6.0 on 2026-12-03, alongside the iroh 1.6.0
bump in `crates/shared/mydia_p2p_core`, after `verify-image.sh` passed against the
multi-platform digest. v1.6.0 adds relay protocol v3, which binds a client's
handshake signature to the relay URL it dialed so a malicious relay cannot
replay it to ours (GHSA-6c8f-xpqm-ff3v), and carries noq's fix for a crash from
two forged Initial packets in one datagram (GHSA-58v7-prvq-5462).

v3 is on without config changes here: `relay_urls` defaults to `https://` plus
`tls.hostname`, which is the name clients dial, and `https_bind_addr` is 443.
`min_protocol_version` is left at its default so pre-1.6 players still connect.
TLS is passed through, so native clients authenticate by TLS keying material
and the signature path only matters for clients that cannot (the web player).

**cae1-2 (basestar) needs an explicit `relay_urls`, and has one.** Caddy
terminates TLS there, so every client authenticates by signature, and the URL
the relay would derive is `https://cae1-1.relay.mydia.dev:8443/`: the loopback
port, and not the cae1-2 name clients dial. Every 1.6 client would be refused.
The nixos module (`modules/hosts/basestar/services/iroh-relay.nix`) sets
`relay_urls = ["https://cae1-2.relay.mydia.dev/", "https://cae1-1.relay.mydia.dev/"]`
alongside the pin; keep the two in step with the names on its certificate.

After the rollout, iroh 1.5.0 and 1.6.0 clients both reached each relay, and
each had its pre-rollout connected-node count back.

## v1.5.0 (2026-11-20)

Both relays moved from v1.4.2 to v1.5.0 on 2026-11-20, alongside the iroh 1.5.0
bump in `crates/shared/mydia_p2p_core`, after `verify-image.sh` passed against the
multi-platform digest. cae1-1 is this directory's deployment on can-1; cae1-2
runs on basestar from the NixOS config (`modules/hosts/basestar/services/iroh-relay.nix`
in the nixos repo), which carries the same pin and must move with this one.
Each had its pre-rollout connected-node count back within a few minutes.

v1.5.0 closes a connection leak during the relay handshake, drops packets that
cannot be encoded instead of disconnecting the receiver, and keeps proxy
credentials out of the debug log.

## v1.4.2 (2026-11-18)

cae1-1 went from v1.0.0 straight to v1.4.2 on 2026-11-18, after
`verify-image.sh` passed. v1.4.2 is iroh's relay security release: a client
could disconnect *another* client with an empty datagram or a frame one byte
too large, a WebSocket ping flood could exhaust memory, and a client that
stopped reading held its connection open forever and blocked shutdown. Six
nodes were connected before the rollout and six had reconnected within 90 s.

The section below records why v1.1.0 to v1.3.0 were skipped.

## Why v1.4.0 was the target

iroh 1.4.0 fixes RUSTSEC-2026-0346 to 0349 by moving to rustls 0.23.46, and n0
asks relay operators to upgrade. The advisories cover Debug impls leaking TLS
secrets (0346), buffered application data sent to the outer server after an ECH
rejection (0347), Brotli certificate decompression allocating up to 1 GiB before
authentication (0348), and an unauthenticated ServerHello downgrading later
connections to classical key exchange (0349).

The v1.1.0, v1.2.0 and v1.3.0 images carry a vulnerable rustls and must not be
adopted. Go from v1.0.0 straight to v1.4.0.

iroh 1.4.0 locks noq-udp 1.4.0, which is past the musl `cmsghdr` panic
(noq#774), so the v1.0.3 failure should not recur. `verify-image.sh` is still
mandatory. Release notes also say iroh-relay 1.4.0 puts a 30 s timeout on
`/generate_204` and closes the connection after one response.

The `n0computer/iroh-relay:v1.4.0` image was not yet on Docker Hub on
2026-10-20. Once it is, resolve the OCI index digest, run `./verify-image.sh`,
then follow "Rollout mechanics" below.

## Pin by digest, tag alongside

Write `image: n0computer/iroh-relay:v1.0.0@sha256:<digest>`. The tag is for humans
reading the manifest and the digest is what selects the binary, so a re-published
tag cannot swap it. Resolve the OCI index digest, which is multi-platform, rather
than the amd64 sub-manifest, so the node still picks its own architecture.

## GA release tags are v-prefixed

Docker Hub publishes `v1.0.0` to `v1.0.3` and `v1.1.0` to `v1.3.0` as of
2026-10-20, with `latest` pointing at `v1.3.0`. Earlier guidance held that 1.0+
drops the `v` prefix, and that is wrong for GA releases. The unprefixed
convention applied only to `1.0.0-rc.0`, where the `v`-prefixed tag was a stale,
segfaulting test build that caused a roughly 3 minute CrashLoopBackOff in
PR #137's rollout. Treat that as a one-release anomaly and check the tag list
before assuming either form:
https://hub.docker.com/r/n0computer/iroh-relay/tags

## Rollout mechanics

ArgoCD syncs this directory from master (app `mydia-iroh-relay`, generated by
`infra/argocd/apps/mydia-infra.yaml`), so merging a PR is the rollout.
Dependabot leaves this image alone on purpose (see `.github/dependabot.yml`):
run `verify-image.sh` on a new tag and `kubectl diff -k` this directory against
can-1 before merging the bump.

`replicas: 1` with `strategy: Recreate` means every apply is a real outage window.
If the pod is not Ready within 90s or enters CrashLoopBackOff, roll back by
reverting the bump on master; ArgoCD deploys the revert like any merge. A
`kubectl set image` alone does not hold: ArgoCD self-heals this app back to the
bad digest within minutes, and the `mydia-infra` ApplicationSet resets any
edit to the Application's sync policy, so there is no lasting way around git.

## Verifying a rollout actually worked

A Ready pod only proves the process started. The relay's counters are process-local
and reset to 0 on restart, so a small `accepts_total` right after a rollout is
expected rather than traffic loss. Success is `accepts_total` growing and
`accepts_total - disconnects_total` climbing back to its pre-rollout value, which
was 4 nodes on 2026-08-19.

There is no public HTTPS path to test. The Service is ClusterIP with no Ingress
in the namespace, so 80 and 443 are not exposed through k8s at all, and only UDP
7842 (QUIC) and 3478 (STUN) have `hostPort`. Probe `/generate_204` against the
**pod IP from the node**; a 404 there is the relay answering, not a fault.

`relayserver_unique_client_keys_total` is useless and still broken in 1.0.3, where
`ClientCounter::default()` is built per connection actor rather than shared.
