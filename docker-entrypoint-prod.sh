#!/bin/sh
set -e

# Default PUID and PGID to 1000 if not set
PUID=${PUID:-1000}
PGID=${PGID:-1000}

# The old -pg images used PostgreSQL without being told. This one image serves
# both databases, and would otherwise open a new, empty SQLite database.
if [ -n "$DATABASE_HOST" ] && [ -z "$DATABASE_TYPE" ] && [ -z "$DATABASE_URL" ]; then
    echo "DATABASE_HOST is set but DATABASE_TYPE is not." >&2
    echo "Set DATABASE_TYPE=postgres to use that server, or DATABASE_TYPE=sqlite for SQLite." >&2
    exit 1
fi

echo "
────────────────────────────────────────
    __  ___          ___
   /  |/  /_  ______/ (_)___ _
  / /|_/ / / / / __  / / __ \`/
 / /  / / /_/ / /_/ / / /_/ /
/_/  /_/\__, /\__,_/_/\__,_/
       /____/

────────────────────────────────────────
User UID:    $PUID
User GID:    $PGID
Timezone:    ${TZ:-UTC}
────────────────────────────────────────
"

# Get current UID and GID of mydia user
CURRENT_UID=$(id -u mydia 2>/dev/null || echo 1000)
CURRENT_GID=$(id -g mydia 2>/dev/null || echo 1000)

# Update user and group IDs if they differ
if [ "$PUID" != "$CURRENT_UID" ] || [ "$PGID" != "$CURRENT_GID" ]; then
    echo "Updating mydia user UID:GID to $PUID:$PGID..."

    # Check if target GID is already in use by another group
    EXISTING_GROUP=$(getent group "$PGID" 2>/dev/null | cut -d: -f1)
    if [ -n "$EXISTING_GROUP" ] && [ "$EXISTING_GROUP" != "mydia" ]; then
        echo "  GID $PGID is already in use by group '$EXISTING_GROUP', removing it..."
        # Try multiple deletion methods
        if ! delgroup "$EXISTING_GROUP" 2>/dev/null && \
           ! groupdel "$EXISTING_GROUP" 2>/dev/null && \
           ! sed -i "/^$EXISTING_GROUP:/d" /etc/group 2>/dev/null; then
            echo "  Warning: Could not remove group '$EXISTING_GROUP', will work around it..."
        fi
    fi

    # Check if target UID is already in use by another user
    EXISTING_USER=$(getent passwd "$PUID" 2>/dev/null | cut -d: -f1)
    if [ -n "$EXISTING_USER" ] && [ "$EXISTING_USER" != "mydia" ]; then
        echo "  UID $PUID is already in use by user '$EXISTING_USER', removing it..."
        deluser "$EXISTING_USER" 2>/dev/null || userdel "$EXISTING_USER" 2>/dev/null || true
    fi

    # Try to update existing user/group, or recreate if it fails
    if ! groupmod -g "$PGID" mydia 2>/dev/null; then
        echo "  Recreating group with GID $PGID..."
        deluser mydia 2>/dev/null || true
        delgroup mydia 2>/dev/null || true
        addgroup -g "$PGID" mydia
        adduser -D -u "$PUID" -G mydia mydia
    elif ! usermod -u "$PUID" mydia 2>/dev/null; then
        echo "  Recreating user with UID $PUID..."
        deluser mydia 2>/dev/null || true
        adduser -D -u "$PUID" -G mydia mydia
    fi

    # vpn-exec is 0750 root:mydia, so the remap leaves it with the old gid and
    # mydia loses exec. Re-group it, then re-apply the file capabilities:
    # chgrp clears security.capability, so setcap must come after it. Fail
    # soft: a missing helper or an unsupported filesystem must never abort boot.
    if [ -x /usr/local/bin/vpn-exec ]; then
        chgrp mydia /usr/local/bin/vpn-exec 2>/dev/null &&
            setcap cap_sys_admin+ep /usr/local/bin/vpn-exec 2>/dev/null ||
            echo "  Warning: could not refresh vpn-exec group and capabilities; the built-in VPN may not work"
    fi

    echo "  Successfully set mydia user to UID:GID $PUID:$PGID"
fi

# Ensure critical directories exist and have correct ownership
mkdir -p /config /data /media

# Only chown application directories, never /media
# /media may be a network mount (NFS/SMB) where chown is slow or fails
# Users should configure mount permissions via UID/GID mapping
chown -R "$PUID:$PGID" /config /data /app

# Set timezone if provided
if [ -n "$TZ" ]; then
    if [ -f "/usr/share/zoneinfo/$TZ" ]; then
        ln -sf "/usr/share/zoneinfo/$TZ" /etc/localtime
        echo "$TZ" > /etc/timezone
        echo "Timezone set to $TZ"
    else
        echo "Warning: Timezone $TZ not found, using UTC"
    fi
fi

# Give the app user access to the render node when one is bind-mounted.
#
# The device path is configurable (HWACCEL_DEVICE, see Mydia.Config and
# Mydia.Streaming.HardwareAccel.Probe) so an operator can pick a render node
# on a multi-GPU host; default to the common single-GPU path when unset.
# Resolve it once and use the same value throughout, so a grant on a
# non-default device actually lands on the device the app will probe.
#
# The gid that owns the node is assigned by the host and has no stable name
# inside the container: on a NixOS host it appears as the bare number 303,
# because Alpine has no matching /etc/group entry. So stat the device and
# add the gid, rather than looking up a group called "render" or "video"
# that may not exist.
#
# Many hosts ship the node 0666, where this is a no-op. Debian and Ubuntu
# commonly ship 0660 root:render, where without this the probe fails with
# Permission denied on a correctly configured host, and the operator reads
# that as Mydia not supporting their GPU.
#
# A host with no GPU is the common case, so every step below fails soft:
# nothing here may abort the entrypoint under `set -e`.
RENDER_DEVICE="${HWACCEL_DEVICE:-/dev/dri/renderD128}"

if [ -e "$RENDER_DEVICE" ]; then
    RENDER_GID="$(stat -c '%g' "$RENDER_DEVICE" 2>/dev/null)" || RENDER_GID=""

    if [ -n "$RENDER_GID" ]; then
        if ! getent group "$RENDER_GID" >/dev/null 2>&1; then
            addgroup -g "$RENDER_GID" render 2>/dev/null || true
        fi

        RENDER_GROUP="$(getent group "$RENDER_GID" 2>/dev/null | cut -d: -f1)"

        if [ -n "$RENDER_GROUP" ]; then
            addgroup mydia "$RENDER_GROUP" 2>/dev/null || true
            echo "Granted mydia access to $RENDER_DEVICE (group $RENDER_GROUP/$RENDER_GID)"
        else
            echo "Warning: found $RENDER_DEVICE but could not resolve or create its group (gid $RENDER_GID); skipping the grant"
        fi
    else
        echo "Warning: found $RENDER_DEVICE but could not read its gid; skipping the grant"
    fi
fi

/usr/local/bin/vpn-preflight

echo "────────────────────────────────────────"
echo "Starting Mydia..."
echo "────────────────────────────────────────"

# Execute the main application as the mydia user
exec su-exec mydia "$@"
