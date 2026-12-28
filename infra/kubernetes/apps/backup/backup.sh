#!/bin/sh
# Nightly backup of can-1's data to R2 with restic. See README.md.
#
# Stages consistent copies under $STAGE, then hands them to restic. Nothing is
# compressed here: restic compresses, and plain files deduplicate between
# nights. Any failure stops the run before `restic backup`, so a snapshot
# always holds every service.
set -eu

VOLUMES=${VOLUMES:-/volumes}
STAGE=${STAGE:-/stage}
data=$STAGE/data
export RESTIC_CACHE_DIR="$STAGE/cache"

log() { printf '%s %s\n' "$(date -u +%H:%M:%S)" "$*"; }
die() { log "ERROR: $*" >&2; exit 1; }

# The directory of one local-path volume, named <pv>_<namespace>_<claim>.
volume() {
  set -- "$VOLUMES"/*_"$1"_"$2"
  [ $# -eq 1 ] && [ -d "$1" ] || die "expected one volume, found: $*"
  printf '%s\n' "$1"
}

# cp fails when a file is deleted while it reads the directory; go again.
copy_dir() {
  mkdir -p "$2"
  for _ in 1 2 3; do
    if cp -a "$1/." "$2/"; then return; fi
    sleep 2
  done
  die "could not copy $1"
}

mkdir -p "$data/relay" "$data/board" "$data/plausible/clickhouse"

# --- metadata-relay -------------------------------------------------------
log "relay"
relay=$(volume metadata-relay metadata-relay-data)
# The vault files are copied before and after the database: a file can be
# replaced in between, and the database copy may name either one.
copy_dir "$relay/backup" "$data/relay/backup"
# VACUUM INTO reads one snapshot of the database while the relay keeps writing.
# `.backup` starts over on every write and may never finish.
# With no WAL file the relay is stopped, and SQLite cannot open the database
# from a read-only mount except as immutable, which would read a torn copy if
# the relay started meanwhile.
[ -e "$relay/metadata_relay.db-wal" ] || die "the relay is not running (no WAL file)"
sqlite3 "file:$relay/metadata_relay.db?mode=ro" \
  ".timeout 30000" "VACUUM INTO '$data/relay/metadata_relay.db'"
copy_dir "$relay/backup" "$data/relay/backup"
copy_dir "$relay/player_logs" "$data/relay/player_logs"
cp -a "$relay/libp2p_keypair.bin" "$data/relay/"

result=$(sqlite3 "$data/relay/metadata_relay.db" "PRAGMA integrity_check")
[ "$result" = ok ] || die "relay database copy is damaged: $result"
sqlite3 "$data/relay/metadata_relay.db" \
  "SELECT path FROM backup_slots WHERE path IS NOT NULL" >"$STAGE/slots"
while read -r path; do
  [ -f "$data/relay/backup/$path" ] || die "vault file missing from the copy: $path"
done <"$STAGE/slots"

# --- board ----------------------------------------------------------------
log "board"
board=$(volume board board-data)
# Lific writes an archive of its database and attachments every hour.
archive=$(find "$board/lific/backups" -name 'lific_*.tar.gz' -mmin -120 | sort | tail -n 1)
[ -n "$archive" ] || die "the board has written no archive for two hours"
tar -xzf "$archive" -C "$data/board"

# --- plausible ------------------------------------------------------------
log "plausible"
pg_dump --no-owner --file="$data/plausible/postgres.sql" "$PLAUSIBLE_POSTGRES_URL"

clickhouse() { curl -sS --fail-with-body --max-time 600 "$PLAUSIBLE_CLICKHOUSE_URL" --data-binary "$1"; }
clickhouse "SELECT name, engine FROM system.tables
  WHERE database = 'plausible_events' AND NOT is_temporary ORDER BY name
  FORMAT TSVRaw" >"$STAGE/tables"
[ -s "$STAGE/tables" ] || die "ClickHouse lists no plausible_events tables"
while read -r table engine; do
  clickhouse "SHOW CREATE plausible_events.\`$table\` FORMAT TSVRaw" \
    >"$data/plausible/clickhouse/$table.sql"
  case $engine in
    Dictionary | *View) ;; # derived from the tables
    *)
      clickhouse "SELECT * FROM plausible_events.\`$table\` FORMAT Native" \
        >"$data/plausible/clickhouse/$table.native"
      ;;
  esac
done <"$STAGE/tables"

# --- restic ---------------------------------------------------------------
log "restic"
# Removes only locks left by a run that died.
restic unlock
cd "$data"
restic backup --host can-1 --tag nightly .
# --max-unused 0: data deleted on the services leaves the repository with the
# last snapshot that held it, instead of lingering in partly used files.
restic forget --host can-1 --keep-within 30d --prune --max-unused 0
if [ "$(date -u +%u)" = 7 ]; then
  restic check --read-data
else
  restic check
fi
log "done"
