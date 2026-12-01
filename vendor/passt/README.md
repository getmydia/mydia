# passt (pasta), patched

The built-in VPN links its `vpn` network namespace to the container's with
pasta (`docker/vpn-preflight.sh`). The Dockerfile's `passt` stage builds it
from the upstream tag in `VERSION`, the version Alpine 3.24 packages, with the
patches in `patches/` applied by `git am`. The runtime and `vpn-netns-test`
stages install that build instead of Alpine's `passt` package.

## Why

pasta isolates itself before forwarding anything, and one of its steps is a
`pivot_root()` into an empty tmpfs. Docker's default seccomp profile denies
`pivot_root` even when the container has `CAP_SYS_ADMIN`, so the stock pasta
exits with `Failed to pivot_root() into empty tmpfs: Operation not permitted`
and the namespace never gets a link. `0001` makes that one `EPERM` a warning:
pasta keeps the original root filesystem (and skips unmounting it) but still
enters its own IPC, UTS and mount namespaces, drops capabilities and installs
its seccomp filter. The alternative was asking every operator to run the
container with `seccomp=unconfined` or a custom profile. pasta also runs as
uid 0 (`--runas 0` in `pasta_args`), because as nobody it cannot join a
namespace owned by the container's user namespace, so without the pivot it
sees the container's filesystem as root, confined only by those remaining
steps.

`docker/vpn-netns-e2e.sh` (CI job `Docker / VPN netns e2e`) runs pasta under
the default profile and fails if this regresses.

## When to drop it

When upstream pasta tolerates a denied `pivot_root()` on its own, or when
Docker's default profile allows it. Check by building the stage without the
patch and running the e2e (see `.github/ci.md`).

## Updating

Set `VERSION` to the new tag (`git ls-remote --tags https://passt.top/passt`).
The build fails unless the tag points at the commit in its suffix
(`2026_05_26.038c51e` must be `038c51e`), so a moved tag cannot slip in. Then
rebase: clone at the tag, `git am vendor/passt/patches/*.patch`, fix any
conflict, and regenerate with `git format-patch --zero-commit -o
vendor/passt/patches <tag>`.
