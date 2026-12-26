# Backing Up and Restoring Mydia

This guide covers the automatic pre-migration backup, the manual backup and restore procedure for SQLite and PostgreSQL, and what to do about configuration files.

!!! warning "The automatic backup is a safety net, not a backup strategy"
    Mydia snapshots its SQLite database before applying pending migrations, so an
    upgrade that goes wrong has something to restore from. That snapshot lands next
    to the database, on the same disk, and there is no equivalent on PostgreSQL. It
    will not survive a lost volume, a failed disk, or a deleted container. Keep
    taking your own backups, off the machine.

## What Mydia does for you

| Database | Pre-migration backup |
|---|---|
| SQLite | Yes. A snapshot is written before pending migrations run, in every deployment: Docker, NixOS, the downloadable server, and the dev shell. |
| PostgreSQL | None. Mydia logs a warning instead. |

On SQLite, Mydia checks for pending migrations at startup, before the migrator
runs. If any are pending it writes `<database>_backup_YYYYMMDD_HHMMSS.db` beside
the original and keeps the 10 most recent. With nothing pending it writes
nothing, so an ordinary restart costs nothing.

The first start of the Rust server on a database from Mydia 0.21 or older ends
the name in `_elixir` and a number instead: how many migrations the database had.
Until that upgrade has finished, Mydia keeps the newest backup for each number and
deletes no other. The one with the lowest number is your database as it was before
the upgrade, unless the log says that the first backup failed or was skipped: then
it can be of a half-finished upgrade. It stays, on top of the 10 most recent, as long as any migration is
pending, however often one fails. A start with nothing pending counts it like any
other backup and deletes it if there are 10 newer ones. Copy it elsewhere if you
want to keep it.

The snapshot is taken with SQLite's own `VACUUM INTO`, not a file copy. This
matters more than it sounds. Mydia runs SQLite in write-ahead-log mode, so
recently committed data can still be sitting in the `mydia.db-wal` sidecar rather
than in `mydia.db` itself. Copying the main file alone would produce a backup
that looks complete and is quietly missing your most recent changes, which you
would only discover when you tried to restore it. `VACUUM INTO` reads through the
log, cannot produce a torn or half-written file, and compacts the result, so the
snapshot is usually smaller than the live database.

On PostgreSQL, Mydia takes no backup. `VACUUM INTO` has no PostgreSQL
equivalent, and Mydia deliberately does not shell out to `pg_dump`, which is not
guaranteed to be installed alongside the server. An unreliable backup is worse
than an honest absence of one. Mydia logs a warning naming the situation instead,
and you should take your own dump before every upgrade using the procedure below.

If the backup fails, and a full disk is the usual reason, Mydia logs the failure
at error level, names what went wrong, states plainly that it is about to migrate
unprotected, and starts anyway. Refusing to boot would lock you out of the
instance over a problem you cannot fix from inside it.

### Turning it off

Set `SKIP_BACKUPS=true` to disable the automatic backup. Snapshotting a
multi-gigabyte database on every upgrade costs time and disk, and if you already
snapshot the volume out of band you may not want a second copy. Mydia logs that
it is skipping the backup and migrates without one.

!!! warning "A volume snapshot is not automatically an equivalent"
    Mydia's backup reads through the write-ahead log, so it always captures
    committed transactions that have not yet reached `mydia.db`. A volume
    snapshot only matches that guarantee if it is atomic across `mydia.db`,
    `mydia.db-wal`, and `mydia.db-shm` together. A snapshot that copies those
    files one at a time, or copies only `mydia.db`, can miss recent writes in
    exactly the way described above. If you are turning the automatic backup off
    in favour of volume snapshots, check that yours is atomic across the whole
    set.

## Before you upgrade

Upgrades are the moment a backup matters, because a migration rewrites your
database in place and a failed one can leave it unusable. The automatic copy
covers the migration itself; it does not cover the disk it sits on. The routine
is:

1. Take a backup with the procedure below.
2. Confirm the backup file exists and is non-empty.
3. Pull the new image and start it.
4. Watch the logs for migration errors before you go and do something else.

See [Updating Mydia](update-mydia.md) for the upgrade itself.

## Manual Backup and Restore

### The secret keys

Unless you set `SECRET_KEY` and `JWT_SECRET_KEY` yourself, Mydia generated them and
keeps them in `secrets.json` in the config folder. Without Docker, that is the data
folder, such as `/var/lib/mydia` on Linux, `~/Library/Application Support/mydia` on
macOS, or `C:\ProgramData\mydia` on Windows. Back that file up with the database, on
PostgreSQL too, and keep the copy private: whoever has it can sign in as anyone.
See [Secret Keys](../reference/environment-variables.md#secret-keys).

Always restore the file together with the database, over any `secrets.json` that is
already there: a fresh install writes its own. With other keys everyone is signed out
and authenticator codes stop working. With no keys at all, Mydia refuses to start on a
database that has users.

If the keys are lost for good, set both variables to
[new values](../reference/environment-variables.md#secret-keys). Everyone then signs
in again, and accounts with two-factor authentication need a recovery code or
[a reset](manage-users.md#two-factor-authentication).

### SQLite

These commands are for Docker Compose. Without Docker, stop and start Mydia as in
[Install without Docker](install-binary.md#update) and use your own paths. On macOS
and Windows the database file is `mydia_dev.db`, so its automatic backups start with
`mydia_dev_backup_`.

**Backup:**

```bash
# Stop the container
docker compose stop mydia

# Copy the database file, with a timestamp so backups don't overwrite each other
cp /path/to/config/mydia.db /path/to/backup/mydia_$(date +%Y%m%d).db

# Copy the secret keys Mydia generated. There is no such file if you set them yourself
cp -p /path/to/config/secrets.json /path/to/backup/

# Start the container
docker compose start mydia
```

Stopping the container first is not optional. A running Mydia keeps recent
writes in `mydia.db-wal`, so copying `mydia.db` on its own from under a live
server gives you an incomplete database. A clean stop folds the log back in and
removes the sidecar. If you find `mydia.db-wal` or `mydia.db-shm` still present
after stopping, copy them alongside the database rather than leaving them behind.

**Restore:**

```bash
# Stop the container
docker compose stop mydia

# Replace the database file with the backup
cp /path/to/backup/mydia_20240101.db /path/to/config/mydia.db

# Replace the secret keys too. Skip this if your backup has no such file
cp -p /path/to/backup/secrets.json /path/to/config/

# Remove any leftover write-ahead log, or SQLite will replay it over your restore
rm -f /path/to/config/mydia.db-wal /path/to/config/mydia.db-shm

# Start the container
docker compose start mydia
```

Restoring an automatic pre-migration backup works the same way. Those snapshots
sit beside the database as `mydia_backup_YYYYMMDD_HHMMSS.db`, so pick the newest
one from before the upgrade (after the first start of the Rust server, the one
ending in `_elixir` and the lowest number):

```bash
docker compose stop mydia
ls -t /path/to/config/mydia_backup_*.db | head
cp /path/to/config/mydia_backup_20240101_120000.db /path/to/config/mydia.db
rm -f /path/to/config/mydia.db-wal /path/to/config/mydia.db-shm
docker compose start mydia
```

Roll the image back at the same time, to the version that was running before the
upgrade. For a backup ending in `_elixir` and a number, that is the Mydia release
you used before you switched to the Rust server, 0.21 or older. Start that release
on it: the Rust server would upgrade the database again.
Restoring an older database under a newer Mydia just replays the migration you
were trying to undo.

### PostgreSQL

Copy `secrets.json` from the config folder as well, and put it back when you restore,
replacing the one that is there (see [The secret keys](#the-secret-keys)).

```bash
# Backup
pg_dump -h localhost -U mydia mydia > backup.sql

# Restore, with Mydia stopped
dropdb -h localhost -U mydia mydia
createdb -h localhost -U mydia mydia
psql -h localhost -U mydia -v ON_ERROR_STOP=1 mydia < backup.sql
```

Restore into a new, empty database, as above. Loading the file into the existing
one fails on every table that is already there and leaves the newer rows in place.

Running PostgreSQL inside the same Docker Compose stack as Mydia? Run the commands through the `postgres` service instead:

```bash
# Backup
docker compose exec -T postgres pg_dump -U mydia mydia > backup.sql

# Restore, with Mydia stopped
docker compose exec postgres dropdb -U mydia mydia
docker compose exec postgres createdb -U mydia mydia
docker compose exec -T postgres psql -U mydia -v ON_ERROR_STOP=1 mydia < backup.sql
```

## Configuration Backup

Settings you changed in the web UI live in the database, so a database backup
captures them. Environment variables and the YAML configuration file live outside
the database, so back them up separately as part of your infrastructure
management. See [How Configuration Works](../explanation/configuration-model.md)
for which settings land where.
