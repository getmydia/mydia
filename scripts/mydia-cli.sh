#!/bin/sh
# The Mydia CLI in the container: `docker exec <container> mydia-cli user list`.
#
# `docker exec` runs as root, so this drops to the server's user first: a
# database file root created would be unreadable to the running server.
set -e

MYDIA_BIN="${MYDIA_BIN:-/app/bin/mydia}"

case "${1:-help}" in
    user | plugin | --version)
        if [ "$(id -u)" = 0 ] && command -v su-exec >/dev/null 2>&1; then
            exec su-exec mydia "$MYDIA_BIN" "$@"
        fi
        exec "$MYDIA_BIN" "$@"
        ;;
    help | --help | -h)
        cat << 'EOF'
Mydia CLI

Usage: mydia-cli <command> [args...]

Commands:
    user <subcommand>     User management (list, add, delete, reset-password, set-role, reset-2fa)
    plugin install <wasm> <manifest> [--approve]
                          Install a plugin that is not in the index

Examples:
    mydia-cli user list
    mydia-cli user list --role=admin
    mydia-cli user add user@example.com myuser --password=a-long-password --role=admin
    mydia-cli user delete user@example.com
    mydia-cli user reset-password admin --password=a-new-password
    mydia-cli user set-role admin admin
    mydia-cli user reset-2fa admin
    mydia-cli plugin install /config/assistant.wasm /config/manifest.json
EOF
        ;;
    eval | rpc | remote)
        echo "Error: '$1' ran Elixir code; the Rust server has no equivalent." >&2
        exit 1
        ;;
    *)
        echo "Error: Unknown command '$1' (see mydia-cli help)" >&2
        exit 1
        ;;
esac
