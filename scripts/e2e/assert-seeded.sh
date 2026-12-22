#!/bin/sh
# Asserts that E2E seeding produced every piece of state the integration tests
# need. Runs on the server VM of the player-e2e NixOS test. Exits non-zero
# naming the first missing item, so a broken seed fails here instead of
# surfacing later as a confusing Dart test failure.
set -eu

ADMIN_EMAIL="${E2E_ADMIN_EMAIL:-admin@test.local}"
VIDEO_PATH="/media/movies/e2e-test-video.mp4"
: "${DATABASE_PATH:?the server's SQLite database}"

fail() {
    echo "ASSERT FAILED: $1" >&2
    exit 1
}

[ -f "$VIDEO_PATH" ] || fail "test video missing at $VIDEO_PATH"

has() {
    count=$(sqlite3 -readonly -cmd '.timeout 10000' "$DATABASE_PATH" "SELECT count(*) FROM $2") ||
        fail "could not query $1"
    [ "$count" -gt 0 ] || fail "$1"
}

has "admin user" "users WHERE email = '$ADMIN_EMAIL' AND role = 'admin'"
has "remote access config" "remote_access_config"
has "library path" "library_paths WHERE path = '/media/movies'"
has "media item" "media_items"
has "media file" "media_files"
echo "Seed assertions passed."
