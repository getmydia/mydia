#!/usr/bin/env bash
# Run a command that can reach this machine and nothing else, and fail when it
# tried to: no test may contact the metadata relay or any other live service.
#
# Usage: scripts/ci/offline.sh <command> [argument...]
#
# The command and everything it starts run under a group of their own, whose
# packets the firewall (nftables) refuses unless they stay on the loopback
# interface. Names are answered by a resolver that knows none and writes down
# each question. When the command ends, every public name it looked up and every
# outside address it tried is printed, and the exit status is 1 even if the
# command succeeded: code under test that shrugs off a failed request would
# otherwise hide it.
#
# Blocked but not reported: names and addresses reserved for tests and
# documentation (RFC 2606, RFC 6761, RFC 5737), names without a dot, reverse
# lookups, and multicast, which only searches the local network. Point a test at a local fake, or at
# a name under `.test`.
#
# Programs outside the group stay reachable over loopback (Postgres from
# `devenv up`) and keep their own network. Linux only; needs root or sudo, nft,
# setpriv and python3. Two runs at once do not disturb each other.
set -euo pipefail

if [ "${1:-}" != --as-root ]; then
  [ $# -gt 0 ] || { echo "usage: $0 <command> [argument...]" >&2; exit 2; }
  # Already inside: the outer run guards and reports this one too.
  if [ -n "${MYDIA_OFFLINE:-}" ]; then exec "$@"; fi

  state="$(mktemp -d)"
  trap 'rm -rf "$state"' EXIT
  # sudo resets the environment and PATH, so both travel in a file. A proxy on
  # this machine would be a way out over loopback, so its variables are dropped.
  # The rest turns off the calls home of the tools that run the tests.
  env -u HTTP_PROXY -u HTTPS_PROXY -u ALL_PROXY -u http_proxy -u https_proxy -u all_proxy \
    MYDIA_OFFLINE=1 npm_config_update_notifier=false ASTRO_TELEMETRY_DISABLED=1 DO_NOT_TRACK=1 \
    env -0 >"$state/env"
  python="$(command -v python3)" || { echo "offline: python3 is missing" >&2; exit 2; }
  as_root=()
  [ "$(id -u)" = 0 ] || as_root=(sudo -n)
  status=0
  "${as_root[@]}" unshare --mount --propagation private \
    bash "$(realpath "${BASH_SOURCE[0]}")" --as-root "$state" "$(id -u)" "$python" "$PWD" "$@" || status=$?
  if [ ! -e "$state/finished" ]; then
    echo "offline: the command did not run, or its network use is unknown" >&2
    [ "$status" -ne 0 ] || status=1
  elif [ -s "$state/report" ]; then
    {
      echo
      echo "FAIL: the command tried to leave this machine (blocked by scripts/ci/offline.sh):"
      sed 's/^/  /' "$state/report"
      echo "Point the code under test at a local fake instead."
    } >&2
    [ "$status" -ne 0 ] || status=1
  fi
  exit "$status"
fi

# As root, in a mount namespace of its own.
state="$2" uid="$3" python="$4" dir="$5"
shift 5
PATH="$PATH:/usr/local/sbin:/usr/sbin:/sbin"

id=$(($$ % 60000))
group=$((100000 + id))
table="mydia_offline_$id"
resolver="127.77.$((id / 256)).$((id % 256))"

nft -f - <<NFT
table inet $table {
  set v4 { type ipv4_addr . inet_proto . inet_service; flags dynamic; size 65535; }
  set v6 { type ipv6_addr . inet_proto . inet_service; flags dynamic; size 65535; }
  chain output {
    type filter hook output priority 0; policy accept;
    # Not "!= $group accept": a packet whose socket is gone, such as the last ones
    # of any other program's connection, matches neither and would be refused.
    meta skgid $group jump guarded
  }
  chain guarded {
    oifname "lo" accept
    meta l4proto { tcp, udp } add @v4 { ip daddr . meta l4proto . th dport }
    meta l4proto { tcp, udp } add @v6 { ip6 daddr . meta l4proto . th dport }
    meta l4proto != { tcp, udp } add @v4 { ip daddr . meta l4proto . 0 }
    meta l4proto != { tcp, udp } add @v6 { ip6 daddr . meta l4proto . 0 }
    meta l4proto tcp reject with tcp reset
    reject with icmpx admin-prohibited
  }
}
NFT
resolver_pid=
# Processes of the group that are still running, such as a server the command left
# behind: they would get the network back with the rules.
leftovers() {
  "$python" -I - "$group" <<'PY'
import pathlib, sys

for status in pathlib.Path("/proc").glob("[0-9]*/status"):
    try:
        fields = dict(line.split(":", 1) for line in status.read_text().splitlines())
    except (OSError, ValueError):
        continue  # it ended meanwhile
    if fields["Gid"].split()[0] == sys.argv[1] and not fields["State"].strip().startswith("Z"):
        print(status.parent.name)
PY
}
stop_leftovers() {
  local signal pids
  for signal in TERM KILL; do
    for _ in $(seq 50); do
      pids="$(leftovers)"
      [ -n "$pids" ] || return 0
      # shellcheck disable=SC2086 # one argument per process
      kill -s "$signal" $pids 2>/dev/null || true
      sleep 0.1
    done
  done
  echo "offline: still running after SIGKILL: $pids" >&2
  return 1
}
cleanup() {
  stop_leftovers || true
  nft delete table inet "$table" || true
  [ -z "$resolver_pid" ] || kill "$resolver_pid" 2>/dev/null || true
}
trap cleanup EXIT

: >"$state/names"
"$python" -I - "$resolver" "$state/names" "$state/ready" <<'PY' &
import pathlib, socketserver, struct, sys, threading

address, names, ready = sys.argv[1:]
log = open(names, "a", buffering=1)


def answer(query):
    """NXDOMAIN for the one question in `query`, whose name is logged."""
    labels, at = [], 12
    while query[at]:
        labels.append(query[at + 1 : at + 1 + query[at]].decode("ascii", "replace"))
        at += query[at] + 1
    log.write(".".join(labels).lower() + "\n")
    # QR, the query's RD, RA, NXDOMAIN; one question, no records.
    flags = 0x8083 | (query[2] & 1) << 8
    return query[:2] + struct.pack(">5H", flags, 1, 0, 0, 0) + query[12 : at + 5]


class Udp(socketserver.BaseRequestHandler):
    def handle(self):
        self.request[1].sendto(answer(self.request[0]), self.client_address)


class Tcp(socketserver.StreamRequestHandler):
    def handle(self):
        while size := self.rfile.read(2):
            reply = answer(self.rfile.read(struct.unpack(">H", size)[0]))
            self.wfile.write(struct.pack(">H", len(reply)) + reply)


tcp = socketserver.ThreadingTCPServer((address, 53), Tcp)
udp = socketserver.ThreadingUDPServer((address, 53), Udp)
threading.Thread(target=tcp.serve_forever, daemon=True).start()
pathlib.Path(ready).touch()
udp.serve_forever()
PY
resolver_pid=$!
for _ in $(seq 100); do
  [ -e "$state/ready" ] && break
  kill -0 "$resolver_pid" 2>/dev/null || { echo "offline: the resolver did not start" >&2; exit 1; }
  sleep 0.1
done

# Every lookup goes to that resolver: glibc's other sources (systemd-resolved,
# nscd) are daemons with a network of their own.
echo "nameserver $resolver" >"$state/resolv.conf"
echo "hosts: files dns" >"$state/nsswitch.conf"
mount --bind "$state/resolv.conf" /etc/resolv.conf
[ ! -e /etc/nsswitch.conf ] || mount --bind "$state/nsswitch.conf" /etc/nsswitch.conf
for socket in /run/nscd/socket /run/systemd/resolve/io.systemd.Resolve; do
  [ ! -S "$socket" ] || mount --bind /dev/null "$socket"
done

mapfile -d '' -t vars <"$state/env"
chmod 755 "$state"
status=0
(
  cd "$dir"
  exec setpriv --reuid "$uid" --regid "$group" --clear-groups \
    env -i "${vars[@]}" "$@"
) || status=$?
stop_leftovers

{
  sort "$state/names" | uniq -c | awk '
    $2 !~ /\./ { next }
    $2 ~ /(^|\.)(test|example|invalid|localhost|local|arpa)$/ { next }
    $2 ~ /(^|\.)example\.(com|net|org)$/ { next }
    { print "looked up " $2 " (" $1 " times)" }'
  for set in v4 v6; do
    nft -j list set inet "$table" "$set" | "$python" -I -c '
import ipaddress, json, sys
documentation = [
    ipaddress.ip_network(net)
    for net in ("192.0.2.0/24", "198.51.100.0/24", "203.0.113.0/24", "2001:db8::/32", "3fff::/20")
]
for item in json.load(sys.stdin)["nftables"]:
    for elem in item.get("set", {}).get("elem", []):
        address, protocol, port = elem["concat"]
        ip = ipaddress.ip_address(address)
        if ip.is_multicast or any(ip in net for net in documentation):
            continue
        print(f"connected to {address} port {port} ({protocol})" if port else f"sent {protocol} to {address}")'
  done
} >"$state/report"
touch "$state/finished"
exit "$status"
