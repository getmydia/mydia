#!/usr/bin/env bash
# Runs docker/vpn-netns-e2e.sh in an image that has it, cut off from the
# internet, and checks that it left the network around it as it found it.
#
# Usage: docker/vpn-netns-e2e-run.sh <image>
#
# The checks run on an internal Docker network: the only thing they can reach is
# this machine, where a small web server stands for the internet. A container of its own (`outer`) holds the network namespace, so its
# routes, rules and nft ruleset can be compared after the checks' container is
# gone.
set -euo pipefail

image="${1:?usage: $0 <image>}"
name="mydia-vpn-e2e-$$"
work="$(mktemp -d)"
server=

cleanup() {
  [ -z "$server" ] || kill "$server" 2>/dev/null || true
  docker rm -f "$name" >/dev/null 2>&1 || true
  docker network rm "$name" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT

docker network create --internal "$name" >/dev/null
bridge="br-$(docker network inspect "$name" -f '{{slice .Id 0 12}}')"
gateway="$(docker network inspect "$name" -f '{{(index .IPAM.Config 0).Gateway}}')"

# A documentation address (TEST-NET-2), which goes away with the bridge. Not one
# of the network's own: gluetun's firewall lets those through, as a user's LAN.
outside=198.51.100.1
docker run --rm --network host --cap-drop ALL --cap-add NET_ADMIN \
  --entrypoint ip "$image" addr add "$outside/32" dev "$bridge"

mkdir "$work/www"
echo "ip=$outside" >"$work/www/trace"
python3 -u -m http.server --bind "$outside" --directory "$work/www" 0 >"$work/server.log" 2>&1 &
server=$!
for _ in $(seq 50); do
  port="$(sed -n 's/.* port \([0-9]*\) .*/\1/p' "$work/server.log")"
  [ -z "$port" ] || break
  sleep 0.1
done
test -n "$port"

# An internal network has no default route, which pasta copies into the VPN's
# namespace. The table is there to be missed, should the checks flush the rules.
docker run -d --name "$name" --network "$name" --cap-drop ALL --cap-add NET_ADMIN \
  --entrypoint sh "$image" -c "
    ip route add default via $gateway &&
    nft add table inet untouched && touch /tmp/ready && exec sleep infinity" >/dev/null
for _ in $(seq 50); do
  docker exec "$name" test -e /tmp/ready 2>/dev/null && break
  sleep 0.1
done

# nft -s leaves out the counters, which move on their own.
snapshot() {
  docker exec "$name" sh -ec '
    test -e /tmp/ready
    for list in "ip route" "ip -6 route" "ip rule" "ip -6 rule" "ip netns list" "nft -s list ruleset"; do
      echo "== $list"
      # Without IPv6 in the kernel its lists fail, the same way both times.
      $list 2>&1 || echo "failed: $?"
    done'
}
snapshot >"$work/before"
grep -q 'table inet untouched' "$work/before"
grep -q '^default via' "$work/before"

# Docker's default seccomp and AppArmor profiles (ubuntu-latest enforces
# docker-default), deliberately: the VPN namespace is built without a single
# mount and pasta is patched to run under both (vendor/passt/README.md), and
# operators run them too. The script prints the confinement it ran under.
# NET_BIND_SERVICE, in Docker's default set, is what gluetun's resolver needs for
# port 53, and the DNS checks listen there in its place.
status=0
docker run --rm --network "container:$name" \
  --cap-drop ALL --cap-add NET_ADMIN --cap-add SYS_ADMIN \
  --cap-add SETUID --cap-add SETGID --cap-add NET_BIND_SERVICE \
  --device /dev/net/tun -e "OUTSIDE_V4=http://$outside:$port/trace" \
  ${VPN_E2E_DOCKER_ARGS:-} \
  --entrypoint /usr/local/bin/vpn-netns-e2e "$image" || status=$?

snapshot >"$work/after"
if ! diff -u "$work/before" "$work/after"; then
  echo "FAIL: the checks changed the network around the VPN" >&2
  status=1
fi
exit "$status"
