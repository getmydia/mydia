#!/bin/sh
# Seeds the E2E test environment: admin user, remote access, test media.
# Runs on the server VM of the player-e2e NixOS test (nix/tests/player-e2e.nix),
# from its mydia-e2e-seed unit, after the app reports healthy.
#
# Fails loudly: a seed that half-succeeds used to surface much later as an
# unexplained Dart test failure.
set -eu

ADMIN_EMAIL="${E2E_ADMIN_EMAIL:-admin@test.local}"
ADMIN_PASSWORD="${E2E_ADMIN_PASSWORD:-testpassword123}"
VIDEO_PATH="/media/movies/e2e-test-video.mp4"
SCRIPT_DIR="$(dirname "$0")"
: "${DATABASE_PATH:?the server's SQLite database}"

echo "E2E: creating admin user $ADMIN_EMAIL"
# As the server's user, so no file in its data directory ends up root's.
runuser -u mydia -- mydia user add "$ADMIN_EMAIL" e2e_admin --password="$ADMIN_PASSWORD" --role=admin

echo "E2E: generating test video"
mkdir -p /media/movies
ffmpeg -y -f lavfi -i testsrc2=duration=5:size=1280x720:rate=24 \
       -f lavfi -i sine=frequency=440:duration=5 \
       -c:v libx264 -preset ultrafast -crf 28 -pix_fmt yuv420p \
       -g 24 -keyint_min 24 \
       -c:a aac -b:a 128k \
       -movflags +faststart \
       "$VIDEO_PATH"
chown mydia:mydia "$VIDEO_PATH"

# The file is pinned as an operator decision (`extra_source = 'operator'`
# below). The clip is 5 seconds and the seeded movie carries no published
# runtime, so the extra classifier would correctly call it a sample and demote
# it, which empties `movie.files`, and every streaming test would fail on a
# null file id. An operator decision is the honest fixture: the seed asserts
# this file IS the feature.
echo "E2E: seeding library entries"
file_size=$(stat -c %s "$VIDEO_PATH")
now=$(date -u +%Y-%m-%dT%H:%M:%SZ)
runuser -u mydia -- sqlite3 -bail -cmd '.timeout 10000' "$DATABASE_PATH" <<SQL
PRAGMA foreign_keys = ON;
BEGIN IMMEDIATE;
INSERT INTO library_paths (id, path, type, inserted_at, updated_at)
  VALUES ('00000000-0000-4000-8000-0000000e2e01', '/media/movies', 'movies', '$now', '$now');
INSERT INTO media_items (id, type, title, year, monitored, category, inserted_at, updated_at)
  VALUES ('00000000-0000-4000-8000-0000000e2e02', 'movie', 'E2E Test Movie', 2025, 1, 'movie', '$now', '$now');
INSERT INTO media_files (id, media_item_id, library_path_id, relative_path, size, resolution,
    codec, audio_codec, metadata, extra_source, inserted_at, updated_at)
  VALUES ('00000000-0000-4000-8000-0000000e2e03', '00000000-0000-4000-8000-0000000e2e02',
    '00000000-0000-4000-8000-0000000e2e01', 'e2e-test-video.mp4', $file_size, '720p',
    'h264', 'aac', '{"duration":5.0}', 'operator', '$now', '$now');
COMMIT;
SQL

sh "$SCRIPT_DIR/assert-seeded.sh"
echo "E2E setup complete."
