#!/bin/sh
# End-to-end check of the VPN kill switch on a real kernel, with no VPN
# account and no internet. Runs as root inside the vpn-netns-test image, which
# docker/vpn-netns-e2e-run.sh starts with Docker's default seccomp and AppArmor
# profiles and only NET_ADMIN, SYS_ADMIN, SETUID, SETGID and NET_BIND_SERVICE.
# It prints the AppArmor confinement first, so a run on an AppArmor host shows
# it was confined. $OUTSIDE_V4 (and, optionally, $OUTSIDE_V6) is the URL of a
# server on this machine that stands for the internet: it is off the loopback,
# behind the default route, and its answer contains `ip=`. The script brings up
# the VPN namespace, its nft kill switch and pasta through vpn-preflight's own
# functions, then checks that:
#
# - root reaches that server outside the namespace (outer-v4) and, through
#   pasta's link, inside it (netns-link, and netns-link-v6 with $OUTSIDE_V6),
#   so the link works and a blocked request below is the kill switch's doing;
# - user mydia, entering through vpn-exec, reaches nothing over IPv4 or IPv6
#   while no tunnel is up (tunneled-v4-blocked, tunneled-v6-blocked);
# - pasta's link in the namespace is named mydia0, outside the kill switch's
#   tunnel globs, whatever the outer interface is called (link-name);
# - vpn-exec refuses programs off its allowlist (allowlist), and runs `ip`
#   for user mydia, which is how Mydia reads the tunnel's address
#   (vpn-exec-ip);
# - DNS that mydia sends inside the namespace, to a loopback resolver or to
#   one off the loopback, over UDP and TCP, lands on 127.0.0.1:53, where
#   gluetun's resolver listens (dns-*), with gluetun's firewall up too
#   (dns-*-gluetun);
# - pasta forwards the outer loopback ports into the namespace (forward);
# - with gluetun running against a VPN server that does not exist, so the
#   tunnel never comes up,
#   its root HTTP proxy is reachable through pasta with the generated
#   credentials, refuses a request without them (proxy-auth-required) and
#   reaches nothing outside (forward-proxy, proxy-no-leak), it tunnels to
#   gluetun's resolver on the namespace's loopback, where Mydia looks names
#   up without leaking them (dns-proxy), and both
#   firewalls hold together (forward-gluetun, tunneled-v4-blocked-gluetun).
#   A gluetun that never listens fails these checks: they are the only proof
#   that its firewall keeps its own traffic in;
# - gluetun left the container's /etc/resolv.conf alone (resolv-conf), and
#   nothing mounted anything in the container (no-mounts);
# - a mydia holder killed by mydia makes vpn-exec fail with 1, and mydia
#   cannot kill the root holder (holder-killed, root-holder-protected);
# - vpn-exec fails with 1 once the namespace is gone (netns-missing).
#
# Prints PASS, FAIL or SKIP per check (INFO for facts that decide nothing)
# and exits 1 if any check failed. Leaves no namespace, pasta or gluetun
# behind.
set -u

VPN_PREFLIGHT_FUNCTIONS_ONLY=1
# shellcheck source=docker/vpn-preflight.sh
. /usr/local/bin/vpn-preflight

# The globals vpn-preflight's main body would set, pointed at scratch paths.
self=/usr/local/bin/vpn-preflight
dir=/tmp/vpn-e2e
log=$dir/gluetun.log
pasta_log=$dir/pasta.log
run=${auth_toml%/*}
snapshot=$run/settings.env
proxy_auth_file=$run/proxyauth
fifo=$run/gluetun.fifo
pasta_fifo=$run/pasta.fifo
servers_stamp=$run/servers-updated
control_port=47800
proxy_port=47801
api_port=3030
tunnel_torrents=1
pid=
writer=
pasta_pid=
pasta_writer=
hash=e2e
dropped=
invalid=0

trace_v4=${OUTSIDE_V4:?the URL of the server that stands for the internet}
trace_v6=${OUTSIDE_V6:-}
failures=0

pass() { echo "PASS $1${2:+ ($2)}"; }
skip() { echo "SKIP $1${2:+ ($2)}"; }
info() { echo "INFO $1"; }
fail() {
    echo "FAIL $1${2:+ ($2)}"
    failures=$((failures + 1))
}

apparmor=$(cat /proc/self/attr/apparmor/current 2>/dev/null || cat /proc/self/attr/current 2>/dev/null)
info "AppArmor confinement: ${apparmor:-none reported}"
info "seccomp mode: $(awk '/^Seccomp:/ {print $2}' /proc/self/status) (2 is filtered)"

# The last $1 lines of the gluetun log ($2 for another), without gluetun's
# ASCII-art banner.
log_tail() {
    grep -v '^[ @.=*%#+:-]*$' "${2:-$log}" 2>/dev/null | tail -n "$1" | sed 's/^/    /'
}

cleanup() {
    [ -z "$pid" ] || engine_stop
    [ -z "$pasta_pid" ] || stop_pasta
    netns_down
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# Exit status of the command line, with its output discarded.
status_of() {
    st=0
    "$@" > /dev/null 2>&1 || st=$?
    printf '%s' "$st"
}

# Runs the rest of the command line as root inside the namespace.
in_netns() {
    nsenter "--net=$netns_path" "$@"
}

# True when curl's exit status $1 means its packets never got out: 7
# (couldn't connect: the nft drop answers EPERM) or 28 (timeout). Anything
# else fails the check: 0 and most other codes (22, 35, 60, ...) mean a
# server answered, and 1 and 126 are vpn-exec's own failures, so a broken
# vpn-exec never passes as a working kill switch.
blocked_status() {
    [ "$1" = 7 ] || [ "$1" = 28 ]
}

check_blocked() {
    chk=$1
    shift
    st=$(status_of su-exec mydia vpn-exec curl -fsS --max-time 10 "$@")
    if blocked_status "$st"; then
        pass "$chk"
    else
        fail "$chk" "curl as mydia exited $st"
    fi
}

# Starts a one-shot nc listener on 127.0.0.1:$2 inside the namespace, connects
# to the same address from outside, and checks the listener got the line.
check_forward() {
    chk=$1
    port=$2
    out=$run/nc-$port.out
    rm -f "$out"
    in_netns nc -l -s 127.0.0.1 -p "$port" > "$out" 2>/dev/null &
    nc_pid=$!
    got=
    attempt=0
    while [ "$attempt" -lt 20 ]; do
        printf 'mydia-e2e-%s\n' "$port" | nc -w 2 127.0.0.1 "$port" > /dev/null 2>&1
        sleep 0.5
        if grep -q "mydia-e2e-$port" "$out" 2>/dev/null; then
            got=1
            break
        fi
        attempt=$((attempt + 1))
    done
    kill "$nc_pid" 2>/dev/null
    wait "$nc_pid" 2>/dev/null
    if [ -n "$got" ]; then
        pass "$chk"
    else
        fail "$chk" "nothing reached 127.0.0.1:$port in the namespace"
    fi
}

# Starts a one-shot nc listener (UDP when $2 is -u, else TCP) on 127.0.0.1:53
# inside the namespace, where gluetun's resolver listens once the tunnel is
# up, and sends a line to $3:53 as user mydia from inside the namespace. The
# check passes when the listener got it: the kill switch rewrote the query's
# destination, and both firewalls let the rewritten query through.
check_dns() {
    chk=$1
    proto=$2
    dest=$3
    out=$run/dns.out
    rm -f "$out"
    # shellcheck disable=SC2086 # $proto is empty or -u
    in_netns nc $proto -l -s 127.0.0.1 -p 53 > "$out" 2>/dev/null &
    nc_pid=$!
    got=
    attempt=0
    while [ "$attempt" -lt 10 ]; do
        # shellcheck disable=SC2086
        printf 'mydia-dns-e2e\n' | in_netns su-exec mydia nc $proto -w 1 "$dest" 53 > /dev/null 2>&1
        sleep 0.3
        if grep -q mydia-dns-e2e "$out" 2>/dev/null; then
            got=1
            break
        fi
        attempt=$((attempt + 1))
    done
    kill "$nc_pid" 2>/dev/null
    wait "$nc_pid" 2>/dev/null
    if [ -n "$got" ]; then
        pass "$chk"
    else
        fail "$chk" "a query from mydia to $dest:53 never reached 127.0.0.1:53"
    fi
}

# As check_dns, but from outside the namespace: a CONNECT through gluetun's
# proxy to 127.0.0.1:53, the path Mydia's own lookups take
# (crates/kernel/net/src/tunnel_dns.rs).
check_dns_proxy() {
    out=$run/dns.out
    rm -f "$out"
    # nc's stdin stays open: at its end nc would half-close the connection,
    # and the proxy then drops both directions before the line arrives.
    sleep 15 | in_netns nc -l -s 127.0.0.1 -p 53 > "$out" 2>/dev/null &
    nc_pid=$!
    attempt=0
    while [ "$attempt" -lt 10 ]; do
        curl -s -o /dev/null --max-time 1 --proxytunnel -x "http://127.0.0.1:$proxy_port" \
            -U "$proxy_creds" http://127.0.0.1:53/mydia-dns-e2e 2>/dev/null
        grep -q mydia-dns-e2e "$out" 2>/dev/null && break
        attempt=$((attempt + 1))
    done
    kill "$nc_pid" 2>/dev/null
    wait "$nc_pid" 2>/dev/null
    if grep -q mydia-dns-e2e "$out" 2>/dev/null; then
        pass dns-proxy
    else
        fail dns-proxy "a tunnel through the proxy never reached 127.0.0.1:53"
    fi
}

check_dns_all() {
    # 127.0.0.53 stands for a loopback resolver (systemd-resolved, Docker's
    # 127.0.0.11), 192.0.2.53 (TEST-NET-1) for one off the loopback.
    check_dns "dns-loopback-udp$1" -u 127.0.0.53
    check_dns "dns-loopback-tcp$1" '' 127.0.0.53
    check_dns "dns-offlink-udp$1" -u 192.0.2.53
    check_dns "dns-offlink-tcp$1" '' 192.0.2.53
}

# Root holds no CAP_CHOWN or CAP_DAC_OVERRIDE here, so what mydia writes,
# mydia creates.
mkdir -p "$run"
chmod 700 "$run"
su-exec mydia mkdir -p "$dir"

mounts_before=$(cat /proc/self/mountinfo)
resolv_before=$(sha256sum < /etc/resolv.conf)

if ! netns_up; then
    fail netns-up "could not create the namespace and its kill switch"
    sed 's/^/    /' "$run/holder.err" 2>/dev/null
    exit 1
fi
pass netns-up "root holder $holder_pid, mydia holder $mydia_holder_pid"
# start_pasta returns once the namespace has a default route (await_link).
start_pasta

# --- Without gluetun: only the nft kill switch ---------------------------

st=$(status_of curl -4 -fsS --max-time 10 "$trace_v4")
if [ "$st" = 0 ]; then pass outer-v4; else fail outer-v4 "curl exited $st"; fi

st=$(status_of in_netns curl -4 -fsS --max-time 10 "$trace_v4")
if [ "$st" = 0 ]; then
    pass netns-link
else
    fail netns-link "root curl in the namespace exited $st; pasta log tail:"
    log_tail 20 "$pasta_log"
fi

check_blocked tunneled-v4-blocked -4 "$trace_v4"

if [ -n "$trace_v6" ]; then
    st=$(status_of in_netns curl -6 -g -fsS --max-time 10 "$trace_v6")
    if [ "$st" = 0 ]; then pass netns-link-v6; else fail netns-link-v6 "root curl -6 in the namespace exited $st"; fi
    check_blocked tunneled-v6-blocked -6 -g "$trace_v6"
else
    skip tunneled-v6-blocked "no OUTSIDE_V6"
fi

st=$(status_of su-exec mydia vpn-exec sh -c true)
if [ "$st" = 126 ]; then pass allowlist; else fail allowlist "vpn-exec sh exited $st, wanted 126"; fi

ip_out=$(su-exec mydia vpn-exec ip -4 -o addr show dev lo 2>&1)
case $ip_out in
    *"inet 127.0.0.1/"*) pass vpn-exec-ip ;;
    *) fail vpn-exec-ip "vpn-exec ip as mydia printed: $ip_out" ;;
esac

# WireGuard's return traffic needs a reverse-path filter that is off or
# loose, or src_valid_mark=1; the namespace takes both from the host.
info "namespace rp_filter=$(in_netns cat /proc/sys/net/ipv4/conf/all/rp_filter 2>/dev/null) src_valid_mark=$(in_netns cat /proc/sys/net/ipv4/conf/all/src_valid_mark 2>/dev/null) (copied from the host)"

# pasta's link must carry the name pasta_args gives it, never the outer
# interface's, which could match the kill switch's tun*/wg* globs.
links=$(in_netns ip -o link show 2>/dev/null | awk -F': ' '{print $2}' | sed 's/@.*//' | grep -vx lo | tr '\n' ' ')
if [ "$links" = "$pasta_ifname " ]; then
    pass link-name "$pasta_ifname"
else
    fail link-name "links in the namespace besides lo: '$links', wanted '$pasta_ifname'"
fi

check_dns_all ''

check_forward forward "$proxy_port"

# --- With gluetun: its firewall on, the tunnel never up ------------------

write_auth_toml "$auth_toml" e2e-not-a-key
write_proxy_auth
proxy_creds=$(cat "$proxy_auth_file")
# No real provider: gluetun would dial its servers. 192.0.2.1 (TEST-NET-1) is
# nobody's, and `custom` has no server list for engine_start to refresh.
printf '%s\n' \
    'VPN_SERVICE_PROVIDER=custom' \
    'VPN_TYPE=openvpn' \
    'OPENVPN_USER=x' \
    'OPENVPN_PASSWORD=x' > "$snapshot"
custom_config=$run/custom.ovpn
printf '%s\n' client 'dev tun' 'proto udp' 'remote 192.0.2.1 1194' nobind > "$custom_config"
export MYDIA_VPN_OPENVPN_CUSTOM_CONFIG="$custom_config"
su-exec mydia touch "$log"
engine_start

listening=
attempt=0
while [ "$attempt" -lt 60 ]; do
    if in_netns ss -Hltn "sport = :$proxy_port" 2>/dev/null | grep -q .; then
        listening=1
        break
    fi
    alive "$pid" || break
    sleep 1
    attempt=$((attempt + 1))
done

if [ -n "$listening" ]; then
    # Through pasta to gluetun's proxy, asking for a port nothing listens on
    # in the namespace: an HTTP error status proves the round trip.
    http_code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 10 \
        -x "http://127.0.0.1:$proxy_port" -U "$proxy_creds" http://127.0.0.1:9/ 2>/dev/null)
    case $http_code in
        407) fail forward-proxy "the proxy refused the generated credentials (HTTP 407)" ;;
        [1-5][0-9][0-9]) pass forward-proxy "HTTP $http_code" ;;
        *) fail forward-proxy "no HTTP answer from the proxy through pasta (got '$http_code')" ;;
    esac

    # Without credentials the proxy must refuse, never forward. A 407, or no
    # answer at all, passes; anything else means it carried the request.
    noauth_code=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 10 \
        -x "http://127.0.0.1:$proxy_port" http://127.0.0.1:9/ 2>/dev/null)
    case $noauth_code in
        407 | 000 | '') pass proxy-auth-required "HTTP ${noauth_code:-none} without credentials" ;;
        *) fail proxy-auth-required "the proxy answered HTTP $noauth_code without credentials" ;;
    esac

    check_dns_proxy

    leak_st=0
    body=$(curl -sS --max-time 10 -x "http://127.0.0.1:$proxy_port" -U "$proxy_creds" \
        "$trace_v4" 2>/dev/null) || leak_st=$?
    case $body in
        *ip=*) fail proxy-no-leak "the proxy fetched the trace with the tunnel down" ;;
        *) pass proxy-no-leak "curl through the proxy exited $leak_st" ;;
    esac
else
    fail proxy-no-leak "gluetun's proxy never listened on $proxy_port; gluetun log tail:"
    log_tail 20
fi

if alive "$pid"; then
    check_forward forward-gluetun "$api_port"
    check_blocked tunneled-v4-blocked-gluetun -4 "$trace_v4"
    # gluetun's firewall is up by the time its proxy listens.
    if in_netns iptables -S OUTPUT 2>/dev/null | grep -q -- '--ctstate DNAT'; then
        check_dns_all -gluetun
    else
        fail dns-gluetun "gluetun's firewall has no rule for the DNS redirect (/iptables/post-rules.txt)"
    fi
else
    fail forward-gluetun "gluetun exited"
    fail tunneled-v4-blocked-gluetun "gluetun exited"
fi

# gluetun points its resolver at $gluetun_resolv_conf, never at the
# container's file, which Mydia outside the namespace still resolves with.
if [ "$(sha256sum < /etc/resolv.conf)" = "$resolv_before" ]; then
    pass resolv-conf "unchanged with gluetun running"
else
    fail resolv-conf "gluetun rewrote /etc/resolv.conf:"
    sed 's/^/    /' /etc/resolv.conf
fi

engine_stop
stop_pasta

# --- The holders ------------------------------------------------------------

# mydia owns its holder and may kill it. vpn-exec must then fail, not run
# outside the namespace: the dead holder stays a zombie of the root holder,
# whose /proc/<pid>/ns/net no longer opens.
st=$(status_of su-exec mydia kill -KILL "$mydia_holder_pid")
sleep 0.5
if [ "$st" != 0 ]; then
    fail holder-killed "mydia could not kill its own holder (kill exited $st)"
elif [ "$(status_of su-exec mydia vpn-exec curl -V)" = 1 ]; then
    pass holder-killed "vpn-exec exits 1"
else
    fail holder-killed "vpn-exec still ran with the mydia holder dead"
fi

if [ "$(status_of su-exec mydia kill -KILL "$holder_pid")" != 0 ] && alive "$holder_pid"; then
    pass root-holder-protected
else
    fail root-holder-protected "mydia killed the root holder"
fi

# --- Without the namespace ------------------------------------------------

netns_down
st=$(status_of su-exec mydia vpn-exec curl -V)
if [ "$st" = 1 ]; then pass netns-missing; else fail netns-missing "vpn-exec exited $st, wanted 1"; fi

if [ "$(cat /proc/self/mountinfo)" = "$mounts_before" ]; then
    pass no-mounts "the container's mount table is unchanged"
else
    fail no-mounts "the container's mount table changed"
fi

if [ "$failures" -gt 0 ]; then
    echo "$failures check(s) failed"
    exit 1
fi
echo "all checks passed"
