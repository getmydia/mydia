#!/bin/sh
# Checks what the experimental VPN (gluetun) needs, then supervises it from a
# background loop. Runs as root from the entrypoint. Never fails the boot:
# problems go into /config/gluetun/preflight, which Mydia shows in the admin
# UI.
#
# The VPN is configured from the admin UI, which writes
# /config/gluetun/settings/settings.env, or from VPN_* in the container
# environment, which wins. The loop polls the file every 2 seconds and starts,
# restarts or stops the VPN to match.
#
# The VPN lives in its own network namespace, so the container's own
# namespace (often the host's) is never touched. While the VPN is wanted the
# loop keeps, in this order: the namespace, held open by vpn-netns-hold; the
# nft kill switch inside it (killswitch_rules), which also sends every DNS
# query to gluetun's resolver; pasta, which links the namespace to the outer
# network and forwards the loopback ports Mydia uses to reach gluetun and
# rqbit; and gluetun itself, run with `nsenter --net`. Gluetun restarts on its
# own, leaving the rest in place, so the kill switch never lapses. Programs
# Mydia runs in the namespace (rqbit, for one) enter it through vpn-exec as
# user mydia.
#
# Nothing here mounts. Docker's default AppArmor profile (Ubuntu and Debian
# hosts) denies every mount, CAP_SYS_ADMIN or not, which rules out
# `ip netns add` (a bind mount under /run/netns), `ip netns exec` (a /sys
# remount and a resolv.conf bind) and a private mount namespace. The
# namespace is reached through /proc/<pid>/ns/net of its holders instead:
# root's tools use the root holder's, and vpn-exec uses the mydia holder's,
# through the symlink $netns_link.
#
# Trust boundary: Mydia runs as the unprivileged user mydia, and everything
# under /config belongs to mydia, so a compromised Mydia can swap any path
# there for a symlink at any time, /config/gluetun itself included. Root
# therefore never opens a path under /config: every read and write there runs
# as mydia (through $as_mydia), so a planted symlink gains nothing mydia could
# not already do. The settings file is copied as mydia into a root-private
# snapshot, and root parses only the snapshot, with an allowlist and no eval.
# What gluetun trusts (its control server's auth file) lives in the
# root-private directory /run/mydia-vpn.
set -u

# Runs the rest of its command line as mydia. Tests set VPN_AS_MYDIA=env to
# run it as the current user.
as_mydia=${VPN_AS_MYDIA:-su-exec mydia}

auth_toml=/run/mydia-vpn/auth.toml
# The HTTP proxy's credentials, `user:password`, generated at each boot
# (write_proxy_auth). Mydia reads its own copy, /config/gluetun/proxyauth.
proxy_auth_file=/run/mydia-vpn/proxyauth
vpn_exec_bin=/usr/local/bin/vpn-exec
gluetun_bin=/usr/local/bin/gluetun
servers_json=/gluetun/servers.json
netns_hold_bin=/usr/local/bin/vpn-netns-hold
# Root's, mode 755, never under /config: the symlink vpn-exec opens (a path
# compiled into vpn-exec) to reach the mydia holder's /proc/<pid>/ns/net.
netns_dir=/run/mydia-netns
netns_link=$netns_dir/vpn
# Where gluetun points its own resolver instead of the container's
# /etc/resolv.conf (vendor/gluetun/patches/0001). Nothing reads it.
gluetun_resolv_conf=/run/mydia-vpn/resolv.conf
# pasta's link inside the namespace. Must not match the kill switch's tunnel
# globs (tun*, wg*, VPN_INTERFACE).
pasta_ifname=mydia0
# Set by netns_up: the holders' pids, and the path root's tools enter the
# namespace by (/proc/<root holder>/ns/net). Empty while there is none.
holder_pid=
mydia_holder_pid=
netns_path=

# The loopback ports pasta forwards into the namespace, when nothing sets them.
default_control_port=47800
default_proxy_port=47801
default_api_port=3030

# The settings-file keys the loop accepts, by name, in the order Mydia writes
# them. All but the loop_only_key ones are passed to gluetun.
settings_key_allowed() {
    case $1 in
        VPN_SERVICE_PROVIDER | VPN_TYPE | OPENVPN_USER | OPENVPN_PASSWORD | \
            WIREGUARD_PRIVATE_KEY | WIREGUARD_ADDRESSES | SERVER_COUNTRIES | \
            SERVER_REGIONS | SERVER_CITIES | SERVER_HOSTNAMES | VPN_PORT_FORWARDING | \
            TUNNEL_TORRENTS | CONTROL_PORT | PROXY_PORT | API_PORT)
            return 0
            ;;
    esac
    return 1
}

# Accepted keys that never reach gluetun. The ports and TUNNEL_TORRENTS are
# read by read_ports: rqbit's API port is forwarded into the namespace only
# while torrents are tunneled.
loop_only_key() {
    case $1 in
        TUNNEL_TORRENTS | CONTROL_PORT | PROXY_PORT | API_PORT) return 0 ;;
    esac
    return 1
}

# Gluetun's name for the operator's VPN_* variable $1: without the prefix,
# unless gluetun's own name has it (VPN_TYPE).
gluetun_key() {
    case $1 in
        VPN_SERVICE_PROVIDER | VPN_TYPE | VPN_INTERFACE | VPN_ENDPOINT_IP | VPN_ENDPOINT_PORT | \
            VPN_UP_COMMAND | VPN_DOWN_COMMAND | VPN_PORT_FORWARDING | VPN_PORT_FORWARDING_*)
            printf '%s' "$1"
            ;;
        *) printf '%s' "${1#VPN_}" ;;
    esac
}

# Exports every MYDIA_VPN_* variable, the deprecated names, under its current
# one, which wins when it is not blank: VPN_FOO for MYDIA_VPN_FOO, and VPN_TYPE
# for MYDIA_VPN_VPN_TYPE. Mydia does the same (crates/kernel/config/src/env_names.rs).
# The provider and the doubled names go first: they won over MYDIA_VPN_TYPE
# and the like.
use_current_names() {
    old_names=$(env | sed -n 's/^\(MYDIA_VPN_[A-Za-z0-9_]*\)=.*/\1/p')
    for name in MYDIA_VPN_SERVICE_PROVIDER \
        $(printf '%s\n' "$old_names" | grep '^MYDIA_VPN_VPN_.') \
        $(printf '%s\n' "$old_names" | grep -v '^MYDIA_VPN_VPN_'); do
        case $name in
            MYDIA_VPN_) continue ;;
            MYDIA_VPN_VPN_?*) new=${name#MYDIA_VPN_} ;;
            *) new=${name#MYDIA_} ;;
        esac
        eval "value=\${$name:-} current=\${$new:-}"
        if blank "$current" && ! blank "$value"; then
            export "$new=$value"
        fi
    done
}

# True for a string of only whitespace, which counts as unset, as in Mydia.
blank() {
    [ -z "$(printf '%s' "$1" | tr -d '[:space:]')" ]
}

# Runs $1 with the environment gluetun gets, replacing this shell (exec), so
# a background caller's $! is gluetun's pid. $2 is the settings snapshot and
# $3, when given, the path of the network namespace to run $1 in (through
# `nsenter --net`, which keeps the environment and does not fork). The
# listeners use
# $control_port and $proxy_port (read_ports). In order, later ones winning
# under `env -i`:
#
# 1. allowlisted KEY=value lines from the snapshot, passed byte for byte;
# 2. the operator's VPN_FOO=bar under gluetun's name (gluetun_key). A blank
#    value for a key the UI also sets is skipped, so it does not erase the
#    file's value (Mydia treats it as unset too);
# 3. Mydia's own values, so they win over any user attempt to set them.
#    DNS_SERVER stays on: the kill switch redirects every DNS query made in
#    the namespace to gluetun's resolver, and the HTTP proxy, which Mydia
#    uses as its "built-in VPN" proxy target, resolves through it too.
#    DNS_RESOLV_CONF_PATH keeps gluetun from rewriting the container's
#    /etc/resolv.conf, which the namespace shares with everything outside
#    it. The resolver and the proxy listen on the namespace's loopback,
#    which pasta forwards to the outer loopback; the proxy takes only the
#    credentials in $proxy_auth_file. The control server's only
#    role comes from the root-owned auth file, and the empty default role
#    grants nothing, so a route that file does not list is refused.
#    Gluetun's own firewall is forced on. Inside the namespace it covers
#    gluetun's root traffic (the proxy, DNS over TLS, the updater), which
#    the nft table lets out on any interface: it allows only loopback, the
#    tunnel and the VPN endpoint, so that traffic fails closed while the
#    tunnel is down. The nft table (killswitch_rules) covers everything else
#    and stays in place while gluetun restarts.
#
# Each value is passed as one argument, so spaces, quotes, $, * and ? reach
# gluetun unchanged. Env names come from `env`, which cannot tell a newline
# inside a value from the start of the next variable: a name that is not
# actually set is skipped.
run_with_gluetun_env() {
    bin=$1
    settings=$2
    netns=${3:-}
    isset=
    value=
    set --
    if [ -f "$settings" ]; then
        while IFS= read -r line || [ -n "$line" ]; do
            case $line in
                *=*)
                    key=${line%%=*}
                    settings_key_allowed "$key" && ! loop_only_key "$key" && set -- "$@" "$line"
                    ;;
            esac
        done < "$settings"
    fi
    for name in $(env | sed -n 's/^\(VPN_[A-Za-z0-9_]*\)=.*/\1/p'); do
        eval "isset=\${$name+x}"
        [ -n "$isset" ] || continue
        eval "value=\${$name}"
        key=$(gluetun_key "$name")
        # VPN_CONTROL_PORT and VPN_PROXY_PORT are read by
        # read_ports and mean nothing to gluetun.
        loop_only_key "$key" && continue
        # Gluetun's firewall is forced on and its HTTP proxy set below, so
        # none of their settings pass through: not the firewall switch (nor
        # FIREWALL, the older name gluetun still reads for it), not a subnet
        # or port list that would widen what gluetun's root traffic may reach,
        # and not the proxy's address or credentials. The one exception is
        # FIREWALL_VPN_INPUT_PORTS: gluetun's firewall drops new connections
        # on the tunnel except on the ports it names, so a port forwarded by
        # hand at the provider needs it. It only opens tunnel input, and
        # passes only as a comma-separated list of ports. OpenVPN's process
        # user is forced to root below; OPENVPN_ROOT, the older name, would
        # take precedence over it in gluetun, so it never passes either.
        case $key in
            FIREWALL_VPN_INPUT_PORTS)
                port_list "$value" || continue
                ;;
            FIREWALL | FIREWALL_* | HTTPPROXY | HTTPPROXY_* | OPENVPN_PROCESS_USER | OPENVPN_ROOT) continue ;;
        esac
        if blank "$value" && settings_key_allowed "$key"; then
            continue
        fi
        # A blank pprof rate would replace the 0 default below with an empty
        # value, which gluetun reads as unset and panics on.
        case $key in
            PPROF_BLOCK_PROFILE_RATE | PPROF_MUTEX_PROFILE_RATE)
                blank "$value" && continue ;;
        esac
        set -- "$@" "$key=$value"
    done
    # The proxy needs the generated credentials: pasta forwards it to the
    # outer loopback, which under host networking is the host's, so without
    # them any local user could send traffic through the operator's VPN. No
    # readable credentials means no proxy at all.
    proxy_user=
    proxy_password=
    [ -r "$proxy_auth_file" ] && IFS=: read -r proxy_user proxy_password < "$proxy_auth_file"
    if [ -n "$proxy_user" ] && [ -n "$proxy_password" ]; then
        set -- "$@" HTTPPROXY=on HTTPPROXY_USER="$proxy_user" HTTPPROXY_PASSWORD="$proxy_password"
    else
        set -- "$@" HTTPPROXY=off
    fi
    # The firewall switch's name at gluetun v3.41.3
    # (internal/configuration/settings/firewall.go).
    #
    # OpenVPN stays root, as in upstream's image (which sets this in its
    # Dockerfile ENV, gone under env -i): unset, gluetun writes
    # `user nonrootuser` into the OpenVPN config, and once OpenVPN drops to
    # that user its UDP socket is no longer root's, so the kill switch, which
    # lets only root out over pasta's link, drops the tunnel's own packets and
    # the connection dies right after it comes up.
    set -- "$@" \
        OPENVPN_PROCESS_USER=root \
        FIREWALL_ENABLED_DISABLING_IT_SHOOTS_YOU_IN_YOUR_FOOT=on \
        HTTP_CONTROL_SERVER_ADDRESS="127.0.0.1:$control_port" \
        HTTP_CONTROL_SERVER_AUTH_CONFIG_FILEPATH="$auth_toml" \
        HTTP_CONTROL_SERVER_AUTH_DEFAULT_ROLE='{}' \
        DNS_ADDRESS=127.0.0.1 \
        DNS_SERVER=on \
        DNS_KEEP_NAMESERVER=off \
        DNS_RESOLV_CONF_PATH="$gluetun_resolv_conf" \
        HTTPPROXY_LISTENING_ADDRESS="127.0.0.1:$proxy_port" \
        HTTPPROXY_STEALTH=on
    [ -z "$netns" ] || set -- "$@" nsenter "--net=$netns"
    # gluetun has no code default for the two pprof rates (upstream's image
    # sets them as Dockerfile ENV) and panics on a nil pointer without them.
    # They come first so the operator's VPN_* can still override them.
    # UPDATER_PERIOD keeps the in-memory server list fresh while gluetun runs
    # (see update_servers for the refresh before each start).
    # HEALTH_TARGET_ADDRESSES: gluetun's startup health check runs as soon as
    # the tunnel comes up, before its own DNS server starts, and upstream's
    # hostname targets then resolve through the container's resolver, which
    # nothing serves inside the namespace (127.0.0.53 under host
    # networking). Cloudflare's and Google's resolvers by address need no
    # lookup; the operator can still override them.
    exec env -i PATH="$PATH" \
        PPROF_BLOCK_PROFILE_RATE=0 \
        PPROF_MUTEX_PROFILE_RATE=0 \
        UPDATER_PERIOD=24h \
        UPDATER_MIN_RATIO="$servers_min_ratio" \
        HEALTH_TARGET_ADDRESSES=1.1.1.1:443,8.8.8.8:443 \
        "$@" \
        "$bin"
}

# True when $1 is a non-empty comma-separated list of ports (valid_port's
# rules: 1..65535, no leading zero, no blanks).
port_list() {
    [ -n "$1" ] || return 1
    case $1 in ,* | *, | *,,*) return 1 ;; esac
    rest=$1
    while [ -n "$rest" ]; do
        item=${rest%%,*}
        [ -n "$item" ] && valid_port "$item" '' > /dev/null || return 1
        case $rest in
            *,*) rest=${rest#*,} ;;
            *) rest= ;;
        esac
    done
    return 0
}

# Prints a valid port: $1 when it is a decimal integer in 1..65535 with no
# leading zero, else $2. A rejected nonblank $1 returns 1.
valid_port() {
    case $1 in
        '')
            printf '%s' "$2"
            return 0
            ;;
        0* | *[!0-9]*) ;;
        *)
            if [ "${#1}" -le 5 ] && [ "$1" -le 65535 ]; then
                printf '%s' "$1"
                return 0
            fi
            ;;
    esac
    printf '%s' "$2"
    return 1
}

# Sets control_port, proxy_port and api_port from the snapshot $1 (the last
# CONTROL_PORT, PROXY_PORT and API_PORT lines), with a non-blank
# VPN_CONTROL_PORT or VPN_PROXY_PORT winning over the file. A
# value that is not a port falls back to the default and counts toward
# $invalid, so run it after read_settings_file. Also sets tunnel_torrents
# from the last TUNNEL_TORRENTS line: 0 only for an explicit 0, else 1, as
# Mydia defaults to tunneling.
read_ports() {
    file_control=
    file_proxy=
    file_api=
    tunnel_torrents=1
    if [ -f "$1" ]; then
        file_control=$(sed -n 's/^CONTROL_PORT=//p' "$1" | tail -n 1)
        file_proxy=$(sed -n 's/^PROXY_PORT=//p' "$1" | tail -n 1)
        file_api=$(sed -n 's/^API_PORT=//p' "$1" | tail -n 1)
        [ "$(sed -n 's/^TUNNEL_TORRENTS=//p' "$1" | tail -n 1)" = 0 ] && tunnel_torrents=0
    fi
    # Trimmed as Mydia's VpnEnv trims them, so " 50001 " is 50001 on both
    # sides; whitespace alone counts as unset.
    blank "${VPN_CONTROL_PORT:-}" || file_control=$(trim "$VPN_CONTROL_PORT")
    blank "${VPN_PROXY_PORT:-}" || file_proxy=$(trim "$VPN_PROXY_PORT")
    control_port=$(valid_port "$file_control" "$default_control_port") || invalid=$((invalid + 1))
    proxy_port=$(valid_port "$file_proxy" "$default_proxy_port") || invalid=$((invalid + 1))
    api_port=$(valid_port "$file_api" "$default_api_port") || invalid=$((invalid + 1))
    return 0
}

# Prints $1 without leading or trailing whitespace.
trim() {
    printf '%s' "$1" | sed 's/^[[:space:]]*//; s/[[:space:]]*$//'
}

# Prints the first conflict among the loopback ports the VPN uses, or nothing
# when there is none. $1 control, $2 proxy, $3 rqbit's API, $4 tunnel_torrents.
# Pasta forwards each from the outer loopback into the namespace's, so two
# services on one port cannot both work. The API port counts only while
# torrents are tunneled; a direct rqbit listens in the outer namespace, where
# pasta then forwards nothing on its port.
port_conflict() {
    if [ "$1" = "$2" ]; then
        printf 'the control port and the proxy port are both %s' "$1"
    elif [ "${4:-1}" != 0 ] && [ "$3" = "$1" ]; then
        printf "the control port and the built-in client's API port are both %s" "$1"
    elif [ "${4:-1}" != 0 ] && [ "$3" = "$2" ]; then
        printf "the proxy port and the built-in client's API port are both %s" "$2"
    fi
}

# Prints the nft script for the kill switch: one inet table (IPv4 and IPv6)
# that exists only inside the namespace. The arguments are the tunnel
# interface globs, `tun*` and `wg*` by default, plus VPN_INTERFACE
# when it names another interface: without it the
# tunnel's own traffic would be dropped. A name that is not a plain
# interface name (at most 15 of [A-Za-z0-9_.-]) is never written into the
# rules. Output may leave by loopback or the tunnel; any other interface,
# which can only be pasta's link, is open only to root and to WireGuard's
# encapsulated packets. pasta would name that link after the outer
# interface, which on a host whose default route is itself a tun* or wg*
# device would match the tunnel globs and let everything out, so pasta_args
# names it $pasta_ifname, outside them. Root there is gluetun, the
# only root process in the namespace (vpn-exec children run as mydia, and
# pasta's sockets live in the outer namespace), and gluetun's own firewall
# keeps its root traffic to the VPN endpoint while the tunnel is down. Kernel
# WireGuard sends its UDP with no owning socket, so skuid never matches it;
# it carries gluetun's fwmark 51820 (0xca6c) instead, and setting a mark
# (SO_MARK) needs CAP_NET_ADMIN, which mydia's children do not have.
# Input takes loopback, replies, and new connections on the tunnel (the
# provider's forwarded port). IPv6 neighbor discovery is accepted both ways:
# the kernel sends it with no socket owner, and without it pasta's link loses
# IPv6. The script replaces the table in one transaction, so reloading it
# never leaves a gap.
#
# DNS: the namespace shares the container's /etc/resolv.conf, which names
# whatever resolver the container uses (127.0.0.53 under systemd-resolved
# host networking, 127.0.0.11 on a Docker bridge, a LAN address). The dns
# chain rewrites every IPv4 query (UDP or TCP port 53) not made by root to
# 127.0.0.1:53, gluetun's resolver, whatever address it was sent to. Root is
# gluetun: its queries are rewritten only when they target a loopback
# resolver, which is its own lookups through /etc/resolv.conf (upstream
# gluetun points that file at its own resolver, but here it may not write it,
# and under host networking it names 127.0.0.53, which nothing serves inside
# the namespace). Root's other port 53 traffic is left alone: gluetun's
# resolver forwarding upstream must not loop back to itself, and a VPN
# endpoint on port 53 (OpenVPN or WireGuard) must reach the provider. NAT runs
# before the filter chain, but the filter chain still sees the interface the
# query was first routed to, so a query rewritten from a LAN resolver would
# match no oifname rule: the output chain accepts exactly those rewritten
# queries (to 127.0.0.1:53, conntrack status dnat), which reach nothing but
# the loopback. gluetun's own firewall needs the same exception
# (docker/vpn-gluetun-post-rules.txt). IPv6 queries are not rewritten, since
# gluetun's resolver listens on IPv4 only; for anyone but root they are
# dropped, so a resolver configured by IPv6 alone fails closed.
killswitch_rules() {
    if [ "$#" -eq 0 ]; then
        set -- 'tun*' 'wg*'
        iface=${VPN_INTERFACE:-}
        case $iface in
            '' | tun* | wg* | *[!A-Za-z0-9_.-]*) ;;
            # Never pasta's link, which would open the kill switch.
            "$pasta_ifname") ;;
            *) [ "${#iface}" -le 15 ] && set -- "$@" "$iface" ;;
        esac
    fi
    nd='icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-advert } accept'
    printf '%s\n' \
        'table inet mydia_vpn' \
        'delete table inet mydia_vpn' \
        'table inet mydia_vpn {' \
        '    chain output {' \
        '        type filter hook output priority filter; policy drop;' \
        '        oifname "lo" accept'
    for glob in "$@"; do
        printf '        oifname "%s" accept\n' "$glob"
    done
    printf '%s\n' \
        '        ip daddr 127.0.0.1 meta l4proto { tcp, udp } th dport 53 ct status dnat accept' \
        '        meta skuid 0 accept' \
        '        meta mark 0x0000ca6c accept' \
        "        $nd" \
        '    }' \
        '    chain dns {' \
        '        type nat hook output priority dstnat; policy accept;' \
        '        meta skuid 0 ip daddr != 127.0.0.0/8 return' \
        '        meta nfproto ipv4 udp dport 53 dnat ip to 127.0.0.1:53' \
        '        meta nfproto ipv4 tcp dport 53 dnat ip to 127.0.0.1:53' \
        '    }' \
        '    chain input {' \
        '        type filter hook input priority filter; policy drop;' \
        '        iifname "lo" accept' \
        '        ct state established,related accept'
    for glob in "$@"; do
        printf '        iifname "%s" ct state new accept\n' "$glob"
    done
    printf '%s\n' \
        "        $nd" \
        '    }' \
        '}'
}

# Prints pasta's arguments: configure the namespace like the outer one, do
# not map the gateway address to the outer host (so root in the namespace
# cannot reach the outer loopback through it), stay in the foreground,
# forward nothing automatically, and forward only the loopback TCP ports
# ($1 control, $2 proxy, $3 rqbit's API) from the outer loopback into the
# namespace's. rqbit's API port is forwarded only when $4 (tunnel_torrents)
# is 1, the default: with torrents direct, rqbit listens on that port in
# the outer namespace itself, and the two would fight over it.
#
# --host-lo-to-ns-lo: without it pasta delivers a loopback forward to the
# namespace's interface address, where nothing listens (gluetun and rqbit
# bind 127.0.0.1), and every connection is refused.
# --runas 0: pasta started as root otherwise drops to nobody before it
# joins the namespace, and nobody cannot setns into a namespace owned by the
# container's user namespace ("Couldn't switch to pasta namespaces").
# --netns is $netns_path, the root holder's /proc/<pid>/ns/net.
# --no-netns-quit: pasta would otherwise watch that path's directory to exit
# with the namespace; the loop stops it itself.
# -I $pasta_ifname: the link's name in the namespace, never the outer
# interface's, which could match the kill switch's tun*/wg* globs.
pasta_args() {
    printf '%s' "--config-net --netns $netns_path --no-netns-quit -I $pasta_ifname --no-map-gw --host-lo-to-ns-lo --runas 0 -f -u none -T none -U none -t 127.0.0.1/$1 -t 127.0.0.1/$2"
    [ "${4:-1}" = 0 ] || printf '%s' " -t 127.0.0.1/$3"
}

# Reads the snapshot $1 into settings_enabled (true only for VPN_ENABLED=true,
# last line wins), dropped (comma-separated keys outside the allowlist, each
# once) and invalid (the count of lines that are not KEY=value with an
# upper-case key). Invalid lines are only counted: their text never reaches a
# file mydia can read.
read_settings_file() {
    settings_enabled=false
    dropped=
    invalid=0
    [ -f "$1" ] || return 0
    while IFS= read -r line || [ -n "$line" ]; do
        [ -n "$line" ] || continue
        key=${line%%=*}
        case $line in
            *=*) ;;
            *) key= ;;
        esac
        case $key in
            '' | *[!ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_]*)
                invalid=$((invalid + 1))
                ;;
            VPN_ENABLED)
                settings_enabled=false
                [ "${line#*=}" = true ] && settings_enabled=true
                ;;
            *)
                settings_key_allowed "$key" && continue
                case ",$dropped," in
                    *",$key,"*) ;;
                    *) dropped=${dropped:+$dropped,}$key ;;
                esac
                ;;
        esac
    done < "$1"
    return 0
}

# Copies the settings file $1, read as mydia and capped at 64 KiB, to the
# root-private snapshot $2 and prints the snapshot's sha256, or `none` with an
# empty snapshot when the file cannot be read. The timeout covers a FIFO
# planted in place of the file.
snapshot_settings() {
    # shellcheck disable=SC2086 # $as_mydia is a command prefix
    if $as_mydia timeout 5 head -c 65536 "$1" > "$2" 2>/dev/null; then
        printf '%s' "$(sha256sum < "$2" | cut -d' ' -f1)"
    else
        : > "$2"
        printf none
    fi
}

# Writes stdin to $1 as mydia with mode $2, through a temp file and a rename.
write_as_mydia() {
    # shellcheck disable=SC2016,SC2086 # the script runs in mydia's shell
    $as_mydia sh -c 'umask 077; tmp="$1.tmp"; rm -f "$tmp" && cat > "$tmp" && chmod "$2" "$tmp" && mv -f "$tmp" "$1"' \
        sh "$1" "$2"
}

# Appends the line $1 to the gluetun log, as mydia.
log_line() {
    # shellcheck disable=SC2016,SC2086 # the script runs in mydia's shell
    printf '%s\n' "$1" | $as_mydia sh -c 'cat >> "$1"' sh "$log"
}

# Writes gluetun's control-server auth file $1: one role, authenticated by the
# API key $2, allowed only the three read routes Mydia uses. gluetun refuses
# every other route, so the key cannot change settings or stop the VPN.
write_auth_toml() {
    rm -f "$1"
    (
        umask 077
        printf '%s\n' \
            '[[roles]]' \
            'name = "mydia"' \
            'auth = "apikey"' \
            "apikey = \"$2\"" \
            'routes = ["GET /v1/vpn/status", "GET /v1/publicip/ip", "GET /v1/portforward"]' \
            > "$1"
    )
}

# Generates the HTTP proxy's credentials: user `mydia` and a random password.
# Root's copy, $proxy_auth_file, is what gluetun is given
# (run_with_gluetun_env); Mydia's copy, $dir/proxyauth (mode 400, written as
# mydia), is what it sends as Proxy-Authorization.
write_proxy_auth() {
    password=$(head -c 24 /dev/urandom | base64 | tr -d '/+=\n')
    rm -f "$proxy_auth_file"
    (
        umask 077
        printf 'mydia:%s\n' "$password" > "$proxy_auth_file"
    )
    printf 'mydia:%s\n' "$password" | write_as_mydia "$dir/proxyauth" 400
}

# True when both copies of the proxy credentials exist and match, writing a
# new pair first if they do not. Mydia's copy is read back as mydia, with a
# timeout and a cap, as every read under /config is. gluetun never starts on
# a pair Mydia does not hold: a proxy Mydia cannot authenticate to would
# leave the VPN unready with nothing to repair it.
ensure_proxy_auth() {
    proxy_auth_match && return 0
    write_proxy_auth
    proxy_auth_match && return 0
    log_line "Could not write the VPN proxy's credentials for Mydia; not starting gluetun, retrying"
    return 1
}

proxy_auth_match() {
    [ -s "$proxy_auth_file" ] || return 1
    # shellcheck disable=SC2086 # $as_mydia is a command prefix
    theirs=$($as_mydia timeout 5 head -c 512 "$dir/proxyauth" 2>/dev/null) || return 1
    [ -n "$theirs" ] && [ "$theirs" = "$(cat "$proxy_auth_file")" ]
}

# Writes the loop status $1: the hash of the settings the loop last acted on
# ($2), the dropped keys ($3) and, when nonzero, the invalid-line count ($4).
write_loop_status() {
    {
        printf 'hash=%s\ndropped=%s\n' "$2" "$3"
        [ "${4:-0}" = 0 ] || printf 'invalid=%s\n' "$4"
    } | write_as_mydia "$1" 644
}

# Prints 1 when the VPN should run: the settings file enables it ($1 is
# `true`) or the environment names a provider.
vpn_wanted() {
    if [ "$1" = true ] || ! blank "${VPN_SERVICE_PROVIDER:-}"; then
        printf 1
    else
        printf 0
    fi
}

# Prints the loop's next step: start, restart, stop or none. $1 is 1 when
# gluetun runs, $2 is 1 when the VPN is wanted, $3 the settings hash gluetun
# was started with and $4 the current one.
loop_action() {
    if [ "$2" = 1 ]; then
        if [ "$1" != 1 ]; then
            printf start
        elif [ "$3" != "$4" ]; then
            printf restart
        else
            printf none
        fi
    elif [ "$1" = 1 ]; then
        printf stop
    else
        printf none
    fi
}

# The gluetun log lives on the persistent /config volume, next to the
# database, and a gluetun that fails at startup restarts every 5s. Before each
# start, a log over $2 bytes (5 MiB by default) moves to $1.1, replacing the
# previous one, so the two files stay bounded however long the loop runs.
# Mydia reads only the tail of the current log. The loop runs this as mydia.
rotate_log() {
    size=$(wc -c 2>/dev/null < "$1" || echo 0)
    if [ "$size" -gt "${2:-5242880}" ]; then
        mv -f "$1" "$1.1"
    fi
}

# The provider gluetun will use: a non-blank VPN_SERVICE_PROVIDER, as in
# run_with_gluetun_env, else the last VPN_SERVICE_PROVIDER line of the snapshot
# $1. Prints nothing when neither names one. Normalized as gluetun's
# readVPNServiceProvider does (lower case, `pia` for private internet access),
# because `gluetun update -providers` takes only the canonical name.
vpn_provider() {
    if ! blank "${VPN_SERVICE_PROVIDER:-}"; then
        name=$VPN_SERVICE_PROVIDER
    elif [ -f "$1" ]; then
        name=$(sed -n 's/^VPN_SERVICE_PROVIDER=//p' "$1" | tail -n 1)
    else
        name=
    fi
    name=$(printf '%s' "$name" | tr '[:upper:]' '[:lower:]')
    [ "$name" = pia ] && name="private internet access"
    printf '%s' "$name"
}

# Prints 1 when provider $2's server list is due for a refresh, else 0. $1 is
# the stamp file update_servers writes ("<epoch> <ok|failed> <provider>") and
# $3 the current epoch. A list refreshed within a day, or a failed attempt
# within the hour, is not retried, so a gluetun that keeps exiting does not
# hammer the provider. `custom` has no list, and gluetun's ProtonVPN updater
# needs account credentials the settings do not carry.
servers_update_due() {
    case $2 in
        '' | custom | protonvpn)
            printf 0
            return 0
            ;;
    esac
    at=0
    result=
    provider=
    [ -r "$1" ] && read -r at result provider < "$1"
    case $at in '' | *[!0-9]*) at=0 ;; esac
    limit=86400
    [ "$result" = ok ] || limit=3600
    if [ "$provider" != "$2" ] || [ $(($3 - at)) -ge "$limit" ]; then
        printf 1
    else
        printf 0
    fi
}

# The share of the known servers a refresh must find to replace the list.
# Gluetun's own 0.8 refuses every refresh once a provider has retired more than
# a fifth of the list, and the list then never sheds the retired ones: PIA went
# from 574 servers to about 440, and gluetun kept waiting out a minute on
# addresses that no longer answer.
servers_min_ratio=0.5

# Refreshes provider $1's server list in $servers_json, which the next gluetun
# reads in place of its built-in list when newer. The built-in list is
# from gluetun's release and providers retire servers: PIA renumbered Montreal
# and gluetun retried the dead addresses forever, never completing a
# handshake. `gluetun update` runs in the container's namespace, outside the
# VPN's, so it reaches the provider (and a resolver) directly even while the
# tunnel is down. A failure
# only costs freshness: gluetun falls back to the list it has. The loop status
# is written first, because the refresh can take a minute and Mydia gives up
# on a settings change it sees unacknowledged for 30 seconds.
update_servers() {
    now=$(date +%s)
    [ "$(servers_update_due "$servers_stamp" "$1" "$now")" = 1 ] || return 0
    write_loop_status "$dir/loop-status" "$hash" "$dropped" "$invalid"
    log_line "Refreshing the $1 server list"
    # Gluetun truncates servers.json before writing the new list, so a refresh
    # that dies partway (a full disk, the timeout) would leave a file the next
    # gluetun cannot decode. Keep the previous one and put it back on failure.
    # A backup that fails (a full disk can leave it partial) would be restored
    # over a good list, so no refresh runs without a complete one.
    rm -f "$servers_json.bak"
    if [ -s "$servers_json" ] && ! cp -p "$servers_json" "$servers_json.bak"; then
        rm -f "$servers_json.bak"
        log_line "Could not back up the server list; skipping the refresh"
        printf '%s failed %s\n' "$now" "$1" > "$servers_stamp"
        return 0
    fi
    result=ok
    env -i PATH="$PATH" timeout 180 "$gluetun_bin" update -enduser \
        -minratio "$servers_min_ratio" -providers "$1" \
        > "$run/update.log" 2>&1 || result=failed
    # shellcheck disable=SC2016,SC2086 # the script runs in mydia's shell
    $as_mydia sh -c 'cat >> "$1"' sh "$log" < "$run/update.log"
    if [ "$result" = ok ]; then
        rm -f "$servers_json.bak"
    else
        if [ -f "$servers_json.bak" ]; then
            mv -f "$servers_json.bak" "$servers_json"
        else
            rm -f "$servers_json"
        fi
        log_line "Server list refresh failed; using the list gluetun has"
    fi
    printf '%s %s %s\n' "$now" "$result" "$1" > "$servers_stamp"
}

# The server list lives in /config/gluetun/servers.json, so a refresh survives
# container recreation. Gluetun can only use a file at $servers_json
# (/gluetun/servers.json: `gluetun update -enduser` hardcodes it), and root
# never opens a path under /config, so that file is a root-owned working
# copy: filled from the persisted list when missing (a new container), read
# as mydia with a timeout and a 32 MiB cap, and copied back as mydia before
# each start, which also keeps what gluetun's in-run updater fetched. A copy
# that is not a whole list is never restored or persisted.
restore_servers() {
    servers_complete "$servers_json" && return 0
    # Gluetun truncates the file before writing a list, so an in-run update
    # that died partway (a full disk) leaves one it cannot decode at startup.
    rm -f "$servers_json"
    mkdir -p "${servers_json%/*}"
    # shellcheck disable=SC2086 # $as_mydia is a command prefix
    if $as_mydia timeout 10 head -c 33554432 "$dir/servers.json" > "$servers_json.tmp" 2>/dev/null &&
        servers_complete "$servers_json.tmp"; then
        mv -f "$servers_json.tmp" "$servers_json"
    else
        rm -f "$servers_json.tmp"
    fi
}

persist_servers() {
    servers_complete "$servers_json" || return 0
    write_as_mydia "$dir/servers.json" 644 < "$servers_json"
}

# True when $1 is a whole list. Gluetun writes it with a two-space indent
# (json.Encoder.SetIndent), so the only line that is exactly `}` is the
# document's own closing brace: inner objects close indented, and JSON
# strings hold no raw newlines. A write or a capped copy cut short, even right
# after an inner `}`, has no such last line.
servers_complete() {
    [ -s "$1" ] && [ "$(tail -n 1 "$1")" = "}" ]
}

# True while process $1 runs. An exited child not yet reaped (a zombie)
# counts as gone.
alive() {
    [ -r "/proc/$1/stat" ] || return 1
    [ "$(sed 's/.*) //' "/proc/$1/stat" 2>/dev/null | cut -c1)" != Z ]
}

# Reaps the exited child $1 into $code, then its log writer $2 on the FIFO
# $3. A child that died before opening the FIFO leaves the writer blocked in
# its open, so the FIFO is opened read-write (which never blocks) and closed,
# which lets that open complete and hands the writer its EOF.
#
# The FIFO is opened again on every check, for a writer that reaches its own
# open only after the first poke. A writer still there after 5 seconds is
# killed: it can only be stuck in that open (as root, before it drops to
# mydia), since one that got the FIFO reads EOF once nothing holds it open.
reap_child() {
    code=0
    wait "$1" 2>/dev/null || code=$?
    [ -n "$2" ] || return 0
    i=0
    while :; do
        exec 3<>"$3"
        exec 3>&-
        alive "$2" && [ "$i" -lt 50 ] || break
        sleep 0.1
        i=$((i + 1))
    done
    kill -KILL "$2" 2>/dev/null
    wait "$2" 2>/dev/null
    return 0
}

# Stops the child $1 (TERM, then KILL after $4 seconds, 30 by default) and
# reaps it and its log writer $2 on the FIFO $3.
stop_child() {
    [ -n "$1" ] || return 0
    kill -TERM "$1" 2>/dev/null
    i=0
    while alive "$1" && [ "$i" -lt "${4:-30}" ]; do
        sleep 1
        i=$((i + 1))
    done
    kill -KILL "$1" 2>/dev/null
    reap_child "$1" "$2" "$3"
}

# Makes the root-private FIFO $1 and starts a writer, running as mydia, that
# appends what comes through it to the log $2 (gluetun's log by default).
# Sets $log_writer to its pid.
open_log_fifo() {
    rm -f "$1"
    mkfifo -m 600 "$1"
    # shellcheck disable=SC2016,SC2086 # the script runs in mydia's shell
    $as_mydia sh -c 'exec cat >> "$1"' sh "${2:-$log}" < "$1" &
    log_writer=$!
}

# Creates the namespace and loads the kill switch, then publishes the
# namespace to vpn-exec. Fails if any step does, so the caller never starts
# pasta or gluetun without the kill switch: gluetun's own firewall covers only
# gluetun, and only while it runs. vpn-exec finds no namespace until the kill
# switch is in it.
#
# No sysctl is set: /proc/sys is read-only in a container and remounting it
# is a mount. A new namespace copies its IPv4 conf from the host's initial
# namespace (net.core.devconf_inherit_init_net=0, the default), never from
# the container's, so rp_filter there is the host's: off (the kernel's
# default) or loose (systemd's) passes WireGuard's return traffic, which
# arrives on pasta's link while the unmarked reverse route points at the
# tunnel. Only a host set to strict rp_filter (1) would need
# net.ipv4.conf.all.src_valid_mark=1, which can no longer be set here.
netns_up() {
    start_holders || return 1
    killswitch_rules | nsenter "--net=$netns_path" nft -f - || return 1
    mkdir -p "$netns_dir" && chmod 755 "$netns_dir" || return 1
    rm -f "$netns_link.tmp"
    ln -s "/proc/$mydia_holder_pid/ns/net" "$netns_link.tmp" &&
        mv -f "$netns_link.tmp" "$netns_link"
}

# Starts vpn-netns-hold, which creates the namespace and holds it twice: as
# root with no capabilities (its own pid, $holder_pid), and as mydia (the pid
# it prints, $mydia_holder_pid). Sets $netns_path to the root holder's
# /proc/<pid>/ns/net. Fails unless both holders are up within 5 seconds and
# in one namespace that is not this one: root reads its holder's namespace
# id, mydia reads its own (neither may read the other's).
start_holders() {
    holder_out=$run/holder.out
    uid=$(id -u mydia) && gid=$(id -g mydia) || return 1
    : > "$holder_out"
    "$netns_hold_bin" "$uid" "$gid" > "$holder_out" 2>> "$run/holder.err" &
    holder_pid=$!
    tries=0
    mydia_holder_pid=
    while :; do
        read -r mydia_holder_pid < "$holder_out" 2>/dev/null
        case $mydia_holder_pid in
            '' | *[!0-9]*) mydia_holder_pid= ;;
            *) break ;;
        esac
        alive "$holder_pid" && [ "$tries" -lt 50 ] || return 1
        sleep 0.1
        tries=$((tries + 1))
    done
    netns_path=/proc/$holder_pid/ns/net
    outer=$(readlink /proc/self/ns/net)
    inner=$(readlink "$netns_path")
    # shellcheck disable=SC2086 # $as_mydia is a command prefix
    mine=$($as_mydia readlink "/proc/$mydia_holder_pid/ns/net")
    [ -n "$inner" ] && [ "$inner" != "$outer" ] && [ "$mine" = "$inner" ]
}

# True while both holders run (a zombie counts as gone).
holders_alive() {
    [ -n "$holder_pid" ] && alive "$holder_pid" &&
        [ -n "$mydia_holder_pid" ] && alive "$mydia_holder_pid"
}

# Unpublishes the namespace first, so new vpn-exec calls fail at once, then
# kills the holders. The namespace, and with it the kill switch, goes once
# nothing is left in it: the caller stops gluetun and pasta first, and a
# vpn-exec child still running (rqbit) keeps it, kill switch included,
# until it exits. Killing the root holder also kills the mydia holder
# (PR_SET_PDEATHSIG), even when root lacks CAP_KILL for mydia's process.
netns_down() {
    rm -f "$netns_link" "$netns_link.tmp"
    [ -z "$mydia_holder_pid" ] || kill -KILL "$mydia_holder_pid" 2>/dev/null
    if [ -n "$holder_pid" ]; then
        kill -KILL "$holder_pid" 2>/dev/null
        wait "$holder_pid" 2>/dev/null
    fi
    holder_pid=
    mydia_holder_pid=
    netns_path=
    return 0
}

# Starts pasta in the background on the current ports, its output going to
# its own log, $pasta_log, rotated like gluetun's before each start. A
# separate file because pasta outlives gluetun's restarts: a rotation of
# gluetun's log would leave pasta's writer appending to the moved file. Sets
# $pasta_pid and $pasta_writer. This pasta is the
# image's own build (vendor/passt/): stock pasta exits when its self-sandbox's
# mounts or pivot_root() are denied, which Docker's default seccomp and
# AppArmor profiles do even with CAP_SYS_ADMIN, and the patch makes those
# warnings, logged once per start.
start_pasta() {
    # shellcheck disable=SC2016,SC2086 # the script runs in mydia's shell
    VPN_PREFLIGHT_FUNCTIONS_ONLY=1 $as_mydia sh -c '. "$1" && rotate_log "$2"' sh "$self" "$pasta_log"
    open_log_fifo "$pasta_fifo" "$pasta_log"
    pasta_writer=$log_writer
    # shellcheck disable=SC2046 # pasta_args prints words with no blanks or globs
    pasta $(pasta_args "$control_port" "$proxy_port" "$api_port" "$tunnel_torrents") > "$pasta_fifo" 2>&1 &
    pasta_pid=$!
    pasta_ports="$control_port $proxy_port $api_port $tunnel_torrents"
    await_link
}

# Waits up to 10 seconds for pasta to give the namespace a default route, so
# gluetun does not start into a namespace with no way out. On a timeout it
# logs and goes on: gluetun retries its connection on its own.
await_link() {
    tries=0
    while [ -z "$(nsenter "--net=$netns_path" ip route show default 2>/dev/null)" ]; do
        if [ "$tries" -ge 20 ]; then
            log_line "pasta gave the VPN namespace no default route within 10s; starting gluetun anyway"
            return 0
        fi
        sleep 0.5
        tries=$((tries + 1))
    done
    return 0
}

stop_pasta() {
    # pasta keeps no state worth a long shutdown, so turning the VPN off
    # waits at most 5 seconds for it.
    stop_child "$pasta_pid" "$pasta_writer" "$pasta_fifo" 5
    pasta_pid=
    pasta_writer=
}

# Starts gluetun in the namespace, in the background, on the current snapshot.
# Its output goes through a root-private FIFO to a writer running as mydia,
# which appends to the log. Sets $pid and $writer.
#
# Returns 1 without starting anything when the proxy credentials cannot be
# installed in both copies (ensure_proxy_auth); the next pass retries.
engine_start() {
    ensure_proxy_auth || return 1
    # shellcheck disable=SC2016,SC2086 # the script runs in mydia's shell
    VPN_PREFLIGHT_FUNCTIONS_ONLY=1 $as_mydia sh -c '. "$1" && rotate_log "$2"' sh "$self" "$log"
    restore_servers
    update_servers "$(vpn_provider "$snapshot")"
    persist_servers
    open_log_fifo "$fifo"
    writer=$log_writer
    run_with_gluetun_env "$gluetun_bin" "$snapshot" "$netns_path" > "$fifo" 2>&1 &
    pid=$!
}

engine_stop() {
    stop_child "$pid" "$writer" "$fifo"
    kill_orphan_openvpn
    pid=
    writer=
}

# Kills an openvpn that outlived the gluetun that started it. gluetun gives up
# on its shutdown after 5 seconds, which happens when it is stopped while still
# connecting, and then exits without its openvpn. That process keeps tun0 and
# its routes, so the next gluetun would send its own handshake into the dead
# tunnel and never connect. Nothing else in the container runs openvpn.
# $1 is the proc directory, /proc by default.
kill_orphan_openvpn() {
    for comm in "${1:-/proc}"/[0-9]*/comm; do
        read -r name 2>/dev/null < "$comm" || continue
        case $name in
            openvpn*)
                orphan=${comm%/comm}
                kill -KILL "${orphan##*/}" 2>/dev/null
                ;;
        esac
    done
    return 0
}

# Brings up what gluetun needs: the namespace with its kill switch, then
# pasta. Either may be up already from an earlier pass. Fails, with the
# namespace torn down, when the kill switch did not load.
vpn_up() {
    if [ "$netns_ready" != 1 ]; then
        if ! netns_up; then
            log_line "Could not set up the VPN network namespace and its kill switch; retrying"
            netns_down
            return 1
        fi
        netns_ready=1
    fi
    # Ports, or whether torrents are tunneled, changed while gluetun was
    # down: pasta forwards the old ones.
    if [ -n "$pasta_pid" ] && [ "$pasta_ports" != "$control_port $proxy_port $api_port $tunnel_torrents" ]; then
        stop_pasta
    fi
    [ -n "$pasta_pid" ] || start_pasta
    return 0
}

# Stops gluetun, then pasta, then lets the namespace go.
vpn_down() {
    engine_stop
    stop_pasta
    netns_down
    netns_ready=0
}

# Logs a port conflict ($1, from port_conflict) once, not on every pass, and
# forgets it once the ports are fixed.
note_conflict() {
    [ "$1" = "$last_conflict" ] ||
        log_line "Not starting the VPN: $1. Give each its own port."
    last_conflict=$1
}

# Every 2 seconds: snapshot the settings, then start, restart or stop the VPN
# to match. loop-status is rewritten after every start or stop, and whenever
# the settings change, so Mydia can tell its file was applied.
supervise() {
    pid=
    writer=
    pasta_pid=
    pasta_writer=
    netns_ready=0
    started=
    reported=
    last_conflict=
    while :; do
        hash=$(snapshot_settings "$dir/settings/settings.env" "$snapshot")
        read_settings_file "$snapshot"
        read_ports "$snapshot"
        conflict=$(port_conflict "$control_port" "$proxy_port" "$api_port" "$tunnel_torrents")
        [ -n "$conflict" ] || last_conflict=

        # Mydia can kill its holder (it is mydia's process), which leaves
        # vpn-exec failing closed; only root kills the root holder. Either
        # way the namespace is rebuilt from scratch: gluetun and pasta stop,
        # and the next pass starts everything again.
        if [ "$netns_ready" = 1 ] && ! holders_alive; then
            log_line "The VPN namespace's holder exited; rebuilding the namespace"
            vpn_down
            started=
        fi

        # Without pasta gluetun has no way out, so it restarts after pasta.
        if [ -n "$pasta_pid" ] && ! alive "$pasta_pid"; then
            reap_child "$pasta_pid" "$pasta_writer" "$pasta_fifo"
            pasta_pid=
            pasta_writer=
            log_line "pasta exited with $code; restarting it and gluetun"
            engine_stop
        fi

        if [ -n "$pid" ] && ! alive "$pid"; then
            reap_child "$pid" "$writer" "$fifo"
            kill_orphan_openvpn
            pid=
            writer=
            log_line "gluetun exited with $code; restarting in 5s"
            sleep 5
            continue
        fi

        running=0
        [ -n "$pid" ] && running=1
        wanted=$(vpn_wanted "$settings_enabled")
        case $(loop_action "$running" "$wanted" "$started" "$hash") in
            start)
                if [ -n "$conflict" ]; then
                    stop_pasta
                    note_conflict "$conflict"
                elif ! vpn_up; then
                    sleep 2
                    continue
                elif engine_start; then
                    started=$hash
                fi
                ;;
            restart)
                engine_stop
                stop_pasta
                started=
                if [ -n "$conflict" ]; then
                    note_conflict "$conflict"
                else
                    start_pasta
                    engine_start && started=$hash
                fi
                ;;
            stop)
                vpn_down
                started=
                ;;
            *)
                # A gluetun that died while the VPN was being turned off
                # leaves pasta and the namespace behind.
                if [ "$wanted" != 1 ] && [ "$netns_ready" = 1 ]; then
                    vpn_down
                elif [ "$hash" = "$reported" ]; then
                    sleep 2
                    continue
                fi
                ;;
        esac
        write_loop_status "$dir/loop-status" "$hash" "$dropped" "$invalid"
        reported=$hash
        sleep 2
    done
}

# Writes the preflight file: net_admin and sys_admin (bits 12 and 21 of the
# CapEff line in $1, normally /proc/self/status; sys_admin also needs
# `unshare -n true` to create a throwaway network namespace, a syscall with
# no mount, as the loop's own), tun, pasta, vpn_exec, mydia_uid and
# src_valid_mark. Sets the same names.
#
# vpn_exec is missing when no_new_privs is set ($1's NoNewPrivs line: it is
# inherited, so Mydia's children have it too, and the kernel then ignores
# vpn-exec's file capability) or when vpn-exec lacks cap_sys_admin (a PGID
# remap re-applies it, which needs SETFCAP). mydia_uid is missing when user
# mydia is root (PUID=0): the kill switch lets root out on pasta's link,
# since root there is meant to be gluetun alone.
preflight() {
    capeff=$(awk '/^CapEff/ {print $2}' "$1")
    net_admin=missing
    [ $(((0x${capeff:-0} >> 12) & 1)) -eq 1 ] && net_admin=ok
    sys_admin=missing
    if [ $(((0x${capeff:-0} >> 21) & 1)) -eq 1 ] && unshare -n true > /dev/null 2>&1; then
        sys_admin=ok
    fi
    tun=ok
    [ -c /dev/net/tun ] || tun=missing
    pasta=ok
    command -v pasta > /dev/null 2>&1 || pasta=missing
    vpn_exec=missing
    if [ "$(awk '/^NoNewPrivs/ {print $2}' "$1")" != 1 ]; then
        case $(getcap "$vpn_exec_bin" 2>/dev/null) in
            *cap_sys_admin*) vpn_exec=ok ;;
        esac
    fi
    mydia_uid=ok
    [ "$(id -u mydia 2>/dev/null)" = 0 ] && mydia_uid=missing

    # Informational only. This is the container's own namespace; the tunnel
    # lives in a fresh netns, which takes its IPv4 conf from the host's
    # initial namespace (netns_up), not the container's, so a compose
    # `sysctls:` entry does not reach it. Mydia does not parse this key and
    # the VPN does not fail on it.
    src_valid_mark=missing
    [ "$(cat /proc/sys/net/ipv4/conf/all/src_valid_mark 2>/dev/null)" = 1 ] && src_valid_mark=ok

    printf 'net_admin=%s\ntun=%s\nsys_admin=%s\npasta=%s\nvpn_exec=%s\nmydia_uid=%s\nsrc_valid_mark=%s\n' \
        "$net_admin" "$tun" "$sys_admin" "$pasta" "$vpn_exec" "$mydia_uid" "$src_valid_mark" |
        write_as_mydia "$dir/preflight" 644
}

# Tests source this file for the functions above and stop here.
if [ "${VPN_PREFLIGHT_FUNCTIONS_ONLY:-}" = 1 ]; then
    # shellcheck disable=SC2317 # exit is the fallback when run, not sourced
    return 0 2>/dev/null || exit 0
fi

# The VPN runs whether or not the built-in torrent client is enabled: Mydia
# can send its own requests through gluetun's HTTP proxy.
self=$0
dir=/config/gluetun
log=$dir/gluetun.log
pasta_log=$dir/pasta.log
run=${auth_toml%/*}
snapshot=$run/settings.env
fifo=$run/gluetun.fifo
pasta_fifo=$run/pasta.fifo
servers_stamp=$run/servers-updated

# /run belongs to root, so mydia cannot plant anything here.
mkdir -p "$run"
chmod 700 "$run"
# vpn-exec must traverse this one, but only root writes it. No namespace
# survives a container restart, so neither may a link to one.
mkdir -p "$netns_dir"
chmod 755 "$netns_dir"
rm -f "$netns_link" "$netns_link.tmp"
# shellcheck disable=SC2086 # $as_mydia is a command prefix
$as_mydia mkdir -p "$dir"

preflight /proc/self/status

if [ "$net_admin" = missing ] || [ "$tun" = missing ] || [ "$sys_admin" = missing ] ||
    [ "$pasta" = missing ] || [ "$vpn_exec" = missing ] || [ "$mydia_uid" = missing ]; then
    # A key left by an earlier boot would point Mydia at a gluetun that is gone.
    # shellcheck disable=SC2086 # $as_mydia is a command prefix
    $as_mydia rm -f "$dir/apikey" "$dir/proxyauth"
    echo "VPN: preflight failed (net_admin=$net_admin tun=$tun sys_admin=$sys_admin pasta=$pasta vpn_exec=$vpn_exec mydia_uid=$mydia_uid); the VPN cannot start"
    [ "$pasta" = ok ] || echo "VPN: pasta is missing from the image; recreate the container"
    [ "$vpn_exec" = ok ] || echo "VPN: vpn-exec cannot enter the VPN namespace; remove no-new-privileges, and add SETFCAP if you drop all capabilities and set PGID"
    [ "$mydia_uid" = ok ] || echo "VPN: Mydia runs as root (PUID=0); set PUID to a non-root user"
    exit 0
fi

key=$(head -c 24 /dev/urandom | base64 | tr -d '/+=\n')
printf '%s' "$key" | write_as_mydia "$dir/apikey" 400
write_auth_toml "$auth_toml" "$key"
write_proxy_auth

use_current_names
supervise &

echo "VPN: supervisor started; gluetun runs while the admin UI or VPN_SERVICE_PROVIDER enables the VPN (experimental)"
