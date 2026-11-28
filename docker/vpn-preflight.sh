#!/bin/sh
# Checks what the experimental VPN (patched gluetun) needs, then supervises
# gluetun from a background loop. Runs as root from the entrypoint. Never fails
# the boot: problems go into /config/gluetun/preflight, which Mydia shows in
# the admin UI.
#
# The VPN is configured from the admin UI, which writes
# /config/gluetun/settings/settings.env, or from MYDIA_VPN_* in the container
# environment, which wins. The loop polls the file every 2 seconds and starts,
# restarts or stops gluetun to match.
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
gluetun_bin=/usr/local/bin/gluetun
servers_json=/gluetun/servers.json

# The settings-file keys the loop accepts, by name, in the order Mydia writes
# them. All but TUNNEL_TORRENTS are passed to gluetun; TUNNEL_TORRENTS, like
# VPN_ENABLED, is read by the loop (split_gid) and never passed on.
settings_key_allowed() {
    case $1 in
        VPN_SERVICE_PROVIDER | VPN_TYPE | OPENVPN_USER | OPENVPN_PASSWORD | \
            WIREGUARD_PRIVATE_KEY | WIREGUARD_ADDRESSES | SERVER_COUNTRIES | \
            SERVER_REGIONS | SERVER_CITIES | SERVER_HOSTNAMES | VPN_PORT_FORWARDING | \
            TUNNEL_TORRENTS)
            return 0
            ;;
    esac
    return 1
}

# True for a string of only whitespace, which counts as unset, as in Mydia.
blank() {
    [ -z "$(printf '%s' "$1" | tr -d '[:space:]')" ]
}

# Runs $1 with the environment gluetun gets, replacing this shell (exec), so
# a background caller's $! is gluetun's pid. $2 is the split group's gid and
# $3 the settings snapshot. In order, later ones winning under `env -i`:
#
# 1. allowlisted KEY=value lines from the snapshot, passed byte for byte;
# 2. the operator's MYDIA_VPN_FOO=bar as FOO=bar, plus
#    MYDIA_VPN_SERVICE_PROVIDER as VPN_SERVICE_PROVIDER, the name gluetun
#    reads. A blank value for a key the UI also sets is skipped, so it does
#    not erase the file's value (Mydia treats it as unset too);
# 3. Mydia's own values, so they win over any user attempt to set them.
#    DNS_SERVER stays on: split DNS needs gluetun's resolver, and so does the
#    HTTP proxy, which Mydia uses as its "built-in VPN" proxy target: it runs
#    in the split group, so it is tunneled, and patch 0003 sends its lookups
#    to that resolver. It listens on loopback only. The control
#    server's only role comes from the root-owned auth file, and the empty
#    default role grants nothing, so a route that file does not list is
#    refused.
#
# Each value is passed as one argument, so spaces, quotes, $, * and ? reach
# gluetun unchanged. Env names come from `env`, which cannot tell a newline
# inside a value from the start of the next variable: a name that is not
# actually set is skipped.
run_with_gluetun_env() {
    bin=$1
    split_gid=$2
    settings=$3
    isset=
    value=
    set --
    if [ -f "$settings" ]; then
        while IFS= read -r line || [ -n "$line" ]; do
            case $line in
                TUNNEL_TORRENTS=*) ;;
                *=*) settings_key_allowed "${line%%=*}" && set -- "$@" "$line" ;;
            esac
        done < "$settings"
    fi
    for name in $(env | sed -n 's/^\(MYDIA_VPN_[A-Za-z0-9_]*\)=.*/\1/p'); do
        eval "isset=\${$name+x}"
        [ -n "$isset" ] || continue
        eval "value=\${$name}"
        key=${name#MYDIA_VPN_}
        if blank "$value" && { settings_key_allowed "$key" || [ "$key" = SERVICE_PROVIDER ]; }; then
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
    blank "${MYDIA_VPN_SERVICE_PROVIDER:-}" ||
        set -- "$@" "VPN_SERVICE_PROVIDER=$MYDIA_VPN_SERVICE_PROVIDER"
    # gluetun has no code default for the two pprof rates (upstream's image
    # sets them as Dockerfile ENV) and panics on a nil pointer without them.
    # They come first so the operator's MYDIA_VPN_* can still override them.
    # UPDATER_PERIOD keeps the in-memory server list fresh while gluetun runs
    # (see update_servers for the refresh before each start). It runs inside
    # the split group, so it only gets through while the tunnel is up.
    exec env -i PATH="$PATH" \
        PPROF_BLOCK_PROFILE_RATE=0 \
        PPROF_MUTEX_PROFILE_RATE=0 \
        UPDATER_PERIOD=24h \
        "$@" \
        SPLIT_TUNNEL_GID="$split_gid" \
        HTTP_CONTROL_SERVER_ADDRESS=127.0.0.1:8000 \
        HTTP_CONTROL_SERVER_AUTH_CONFIG_FILEPATH="$auth_toml" \
        HTTP_CONTROL_SERVER_AUTH_DEFAULT_ROLE='{}' \
        DNS_ADDRESS=127.0.0.1 \
        DNS_SERVER=on \
        HTTPPROXY=on \
        HTTPPROXY_LISTENING_ADDRESS=127.0.0.1:8888 \
        HTTPPROXY_STEALTH=on \
        "$bin"
}

# Prints the split group's gid for the snapshot $1: $vpn_gid (mydia-vpn)
# when torrents go direct, else $torrent_gid (mydia-torrent). A
# MYDIA_TORRENT_THROUGH_VPN that parses as a boolean, as Mydia parses it
# (true/1/yes/on, false/0/no/off, any case, surrounding blanks ignored),
# wins; otherwise the snapshot's last TUNNEL_TORRENTS line decides, and
# only `0` sends torrents direct. Gluetun itself is in the group either way,
# so its HTTP proxy is always tunneled.
split_gid() {
    through=$(printf '%s' "${MYDIA_TORRENT_THROUGH_VPN:-}" | tr '[:upper:]' '[:lower:]' | tr -d '[:space:]')
    case $through in
        true | 1 | yes | on) through=1 ;;
        false | 0 | no | off) through=0 ;;
        *)
            through=
            [ -f "$1" ] && through=$(sed -n 's/^TUNNEL_TORRENTS=//p' "$1" | tail -n 1)
            ;;
    esac
    if [ "$through" = 0 ]; then
        printf '%s' "$vpn_gid"
    else
        printf '%s' "$torrent_gid"
    fi
}

# Removes the marking rule (patch 0001's `--gid-owner` MARK) of the split
# group that $1 is not. The namespace keeps a stopped gluetun's rules, and a
# restarted gluetun only replaces the rules it is about to add, so after the
# torrent toggle flips the previous group's sockets would stay marked:
# torrents meant to go direct would stay tunneled. Only the other group's
# rule goes, so the current group's marking and the kill switch (which
# matches the mark, not the group) never lapse. Gluetun picks whichever
# iptables backend works, so every installed variant is tried; -D removes
# one copy per call, and a missing rule or binary is not an error.
drop_stale_split_mark() {
    if [ "$1" = "$torrent_gid" ]; then
        stale=$vpn_gid
    else
        stale=$torrent_gid
    fi
    [ -n "$stale" ] || return 0
    for bin in iptables iptables-nft iptables-legacy ip6tables ip6tables-nft ip6tables-legacy; do
        command -v "$bin" > /dev/null 2>&1 || continue
        i=0
        while [ "$i" -lt 16 ] &&
            "$bin" -t mangle -D OUTPUT -m owner --gid-owner "$stale" -j MARK --set-mark 0x5154 > /dev/null 2>&1; do
            i=$((i + 1))
        done
    done
    return 0
}

# Prints the split groups that are unusable, space-separated, or nothing.
# $1 is mydia-torrent's gid, $2 mydia-vpn's and $3 mydia's own. Each must
# exist and differ from mydia's gid, or the setgid binaries (or gluetun
# alone) would not be told apart from the rest of Mydia's traffic, and the
# two must differ, or torrents could never go direct.
bad_split_groups() {
    bad=
    if [ -z "$1" ] || [ "$1" = "$3" ]; then
        bad=mydia-torrent
    fi
    if [ -z "$2" ] || [ "$2" = "$3" ] || [ "$2" = "$1" ]; then
        bad=${bad:+$bad }mydia-vpn
    fi
    printf '%s' "$bad"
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
    if [ "$1" = true ] || ! blank "${MYDIA_VPN_SERVICE_PROVIDER:-}"; then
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

# The provider gluetun will use: a non-blank MYDIA_VPN_SERVICE_PROVIDER, as in
# run_with_gluetun_env, else the last VPN_SERVICE_PROVIDER line of the snapshot
# $1. Prints nothing when neither names one. Normalized as gluetun's
# readVPNServiceProvider does (lower case, `pia` for private internet access),
# because `gluetun update -providers` takes only the canonical name.
vpn_provider() {
    if ! blank "${MYDIA_VPN_SERVICE_PROVIDER:-}"; then
        name=$MYDIA_VPN_SERVICE_PROVIDER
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

# Refreshes provider $1's server list in $servers_json, which the next gluetun
# reads in place of its built-in list when newer. The built-in list is
# from gluetun's release and providers retire servers: PIA renumbered Montreal
# and gluetun retried the dead addresses forever, never completing a
# handshake. `gluetun update` returns before gluetun joins the split group, so
# it reaches the provider directly even while the tunnel is down. A failure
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
    env -i PATH="$PATH" timeout 180 "$gluetun_bin" update -enduser -providers "$1" \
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

# Starts gluetun in the background on the current snapshot. Its output goes
# through a root-private FIFO to a writer running as mydia, which appends to
# the log.
start_gluetun() {
    # shellcheck disable=SC2016,SC2086 # the script runs in mydia's shell
    VPN_PREFLIGHT_FUNCTIONS_ONLY=1 $as_mydia sh -c '. "$1" && rotate_log "$2"' sh "$self" "$log"
    restore_servers
    update_servers "$(vpn_provider "$snapshot")"
    persist_servers
    rm -f "$fifo"
    mkfifo -m 600 "$fifo"
    # shellcheck disable=SC2016,SC2086 # the script runs in mydia's shell
    $as_mydia sh -c 'exec cat >> "$1"' sh "$log" < "$fifo" &
    writer=$!
    gid=$(split_gid "$snapshot")
    drop_stale_split_mark "$gid"
    run_with_gluetun_env "$gluetun_bin" "$gid" "$snapshot" > "$fifo" 2>&1 &
    pid=$!
}

# Stops gluetun: TERM, then KILL after 30 seconds.
stop_gluetun() {
    kill -TERM "$pid" 2>/dev/null
    i=0
    while alive "$pid" && [ "$i" -lt 30 ]; do
        sleep 1
        i=$((i + 1))
    done
    kill -KILL "$pid" 2>/dev/null
    wait "$pid" 2>/dev/null
    wait "$writer" 2>/dev/null
    pid=
}

# Every 2 seconds: snapshot the settings, then start, restart or stop gluetun
# to match. loop-status is rewritten after every start or stop, and whenever
# the settings change, so Mydia can tell its file was applied.
supervise() {
    pid=
    writer=
    started=
    reported=
    while :; do
        hash=$(snapshot_settings "$dir/settings/settings.env" "$snapshot")
        read_settings_file "$snapshot"

        if [ -n "$pid" ] && ! alive "$pid"; then
            code=0
            wait "$pid" || code=$?
            wait "$writer" 2>/dev/null
            pid=
            log_line "gluetun exited with $code; restarting in 5s"
            sleep 5
            continue
        fi

        running=0
        [ -n "$pid" ] && running=1
        case $(loop_action "$running" "$(vpn_wanted "$settings_enabled")" "$started" "$hash") in
            start)
                start_gluetun
                started=$hash
                ;;
            restart)
                stop_gluetun
                start_gluetun
                started=$hash
                ;;
            stop)
                stop_gluetun
                started=
                ;;
            *)
                if [ "$hash" = "$reported" ]; then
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
run=${auth_toml%/*}
snapshot=$run/settings.env
fifo=$run/gluetun.fifo
servers_stamp=$run/servers-updated

# /run belongs to root, so mydia cannot plant anything here.
mkdir -p "$run"
chmod 700 "$run"
# shellcheck disable=SC2086 # $as_mydia is a command prefix
$as_mydia mkdir -p "$dir"

# CAP_NET_ADMIN is bit 12 of the effective capability mask.
net_admin=missing
capeff=$(awk '/^CapEff/ {print $2}' /proc/self/status)
[ $(( (0x$capeff >> 12) & 1 )) -eq 1 ] && net_admin=ok
tun=ok
[ -c /dev/net/tun ] || tun=missing

# Informational: strict reverse path filtering (rp_filter=1) drops replies on
# the tunnel unless this sysctl is 1. Docker mounts /proc/sys read-only, so
# gluetun cannot set it; the container needs `sysctls:` in its compose file.
# Mydia does not parse this key yet and the VPN does not fail on it.
src_valid_mark=missing
[ "$(cat /proc/sys/net/ipv4/conf/all/src_valid_mark 2>/dev/null)" = 1 ] && src_valid_mark=ok

# Both split groups are checked, whichever the settings select now, so
# flipping the torrent toggle later cannot pick a broken one.
torrent_gid=$(getent group mydia-torrent | cut -d: -f3)
vpn_gid=$(getent group mydia-vpn | cut -d: -f3)
bad_groups=$(bad_split_groups "$torrent_gid" "$vpn_gid" "$(id -g mydia)")
split_group=ok
[ -z "$bad_groups" ] || split_group=missing

printf 'net_admin=%s\ntun=%s\nsplit_group=%s\nsrc_valid_mark=%s\n' \
    "$net_admin" "$tun" "$split_group" "$src_valid_mark" |
    write_as_mydia "$dir/preflight" 644

if [ "$net_admin" = missing ] || [ "$tun" = missing ] || [ "$split_group" = missing ]; then
    # A key left by an earlier boot would point Mydia at a gluetun that is gone.
    # shellcheck disable=SC2086 # $as_mydia is a command prefix
    $as_mydia rm -f "$dir/apikey"
    echo "VPN: preflight failed (net_admin=$net_admin tun=$tun split_group=$split_group); the VPN cannot start"
    for group in $bad_groups; do
        echo "VPN: group $group is missing or shares a gid with mydia (PGID) or the other VPN group; recreate the container or pick another PGID"
    done
    exit 0
fi

key=$(head -c 24 /dev/urandom | base64 | tr -d '/+=\n')
printf '%s' "$key" | write_as_mydia "$dir/apikey" 400
write_auth_toml "$auth_toml" "$key"

supervise &

echo "VPN: supervisor started; gluetun runs while the admin UI or MYDIA_VPN_SERVICE_PROVIDER enables the VPN (experimental)"
