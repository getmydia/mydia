# Upgrade to the Rust server

Mydia Server has been rewritten in Rust. It uses the same database, the same
settings and the same player as the Elixir server, which ends with version 0.21.
You can switch from any release, 0.1 or later, without updating to 0.21 first.

- `master` and `master-pg` are the Rust server now. The next release will be too;
  until then `latest` stays on 0.21.
- `beta` and `beta-pg` are its prereleases. The first one, `1.0.0-beta.1`, starts
  only on a database from 0.21, so use `master` if you come from an older version.
- The images run on x86-64 (amd64) and arm64.
- One image covers both databases. The `-pg` tags are the same image with
  PostgreSQL as the default database.
- `next`, the tag the Rust server was previewed under, still works and is the
  same image as `master`.
- On NixOS, the flake's module runs the Rust server. The steps are in
  [NixOS deployment](nixos.md#upgrade-from-the-elixir-server).

## Before you switch

1. **Write down the version you run now.** You need it if you want to go back.

2. **Back up `/config` while Mydia is stopped.** With PostgreSQL, also dump the
   database: Mydia does not back it up for you. See
   [Backup and restore](backup-restore.md).

    ```bash
    docker compose stop mydia
    cp -a ./config/mydia ./config/mydia-before-rust

    # PostgreSQL only
    docker compose exec -T postgres pg_dump -U mydia mydia > mydia.sql
    ```

3. **Check for a `config.yml` in `/config`.** The 0.21 image never read it; the
   Rust server does. Settings you saved in the web UI and environment variables
   still override it, but remove or fix a file you had forgotten: one with
   invalid YAML or values stops the server from starting.

If you run a version before 0.14, also read
[Coming from a version before 0.14](#coming-from-a-version-before-014).

## Try it on a copy first

Run the Rust server on the copy, on another port, with your own server stopped
or its download client and automatic searches turned off in the copy. Two
servers with the same settings would both download and import.

```bash
cp -a ./config/mydia-before-rust ./config/mydia-copy
```

If you fixed or removed a `config.yml` above, do the same in
`./config/mydia-copy`. Leave the backup as it is.

!!! danger "PostgreSQL: copy the database too"
    Copying `/config` does not copy a PostgreSQL database. With your usual
    `DATABASE_NAME` the Rust server would upgrade and use your real one. Restore
    your dump into a second database first, and give the copy its name:

    ```bash
    docker compose exec postgres createdb -U mydia mydia_copy
    docker compose exec -T postgres psql -U mydia -v ON_ERROR_STOP=1 mydia_copy < mydia.sql
    ```

```yaml
services:
  mydia-copy:
    image: ghcr.io/getmydia/mydia:master
    environment:
      # Everything your current service has, including both secrets
      - SECRET_KEY_BASE=...
      - GUARDIAN_SECRET_KEY=...
      # PostgreSQL only: the second database, never your real one.
      # Leave DATABASE_URL out: it would win over DATABASE_NAME.
      # - DATABASE_TYPE=postgres
      # - DATABASE_NAME=mydia_copy
    volumes:
      - ./config/mydia-copy:/config
      - /path/to/media:/media:ro
    ports:
      - "4001:4000"
```

Keep `SECRET_KEY_BASE` and `GUARDIAN_SECRET_KEY` unchanged. Two-factor secrets
are encrypted with the first, and signed-in devices are recognized by the second.

The Rust server also has [new names](../reference/environment-variables.md#deprecated-names)
for these and a few other variables. The old names keep working, and 0.21 reads
only them, so leave them as they are while you might still go back. If the
container already gets a `SECRET_KEY` or `JWT_SECRET_KEY` meant for something else,
remove it first: it would win over the old name.

## Switch

Change only the image (`master-pg` with PostgreSQL), then pull and start:

```yaml
image: ghcr.io/getmydia/mydia:master
```

```bash
docker compose pull mydia
docker compose up -d mydia
docker compose logs -f mydia
```

The first start upgrades the database. It can take a few minutes on a large
library, and the web interface opens only when it is done. The log names each
step. If one fails, Mydia stops and says which. The next start goes on from there.
From 0.21 there is little or nothing to upgrade.

With SQLite, Mydia first saves a copy next to the database. With PostgreSQL it does
not, so make sure you have the dump.

Add `stop_grace_period: 30s` to the service as well. Stopping can wait up to 15
seconds for a running job, and Docker kills a container after 10 by default.

Volumes, ports, `PUID`/`PGID`, GPU devices and the capabilities for the built-in
VPN stay as they are. People have to sign in again in the web interface.

Torrents you already imported keep seeding as before. For new imports,
[Remove After Import](connect-download-client.md#remove-after-import), if you have
it on, can delete a torrent without a seeding limit right after the import. The
link has the rules for each client and for private trackers.

## Coming from a version before 0.14

Mydia no longer supports music, book and adult libraries. The first start changes
this:

- **Their records are saved, then removed from the database.** Mydia writes them to
  a new folder in `/config/archives`, whose name starts with `mba-`, with one
  `.ndjson` file for each table. If it cannot write there, it uses another folder, so
  take the full path from the log and make sure that folder is on storage you keep.
- **The libraries stay in the list as Mixed ones, but are no longer monitored.** No
  file in them is moved or deleted. One that was set in the environment is hidden if
  the environment does not name it any more: name its path there again to see it.
  Remove them, or point them at a folder of videos. If you monitor one as it is, a
  scan finds only the videos in it and leaves every other file alone.
- **Files without a movie or an episode move to the import page**, where you can
  match them. A few cannot, such as files that were in the trash or outside every
  library. Mydia forgets those and names each one in the log. The files stay on disk.
  Versions 0.1 to 0.4 did not store a library that was set only in the environment,
  so all its unmatched files are among them. To find them again, start a scan of that
  library on the import page.

## Go back

Stop the container, restore the backup from before the switch, and put back the
image of the version you ran before. Do not start the Elixir server on a database the
Rust server has used: it was not tested, and downloads and imports made since would be
in a state the Elixir server did not write.

```bash
docker compose stop mydia
mv ./config/mydia ./config/mydia-rust
cp -a ./config/mydia-before-rust ./config/mydia
```

If you have no backup of your own, use the copy Mydia made of a SQLite database. Its
name ends in `_elixir` and a number.
[Backup and restore](backup-restore.md#sqlite) says which one to take. There is no copy
if you set `SKIP_BACKUPS` or if it failed, which the log says. If only the first one
failed, the oldest copy can be of a half-finished upgrade.

With PostgreSQL, also replace the database before you start the old image.
Restoring `/config` alone is not enough, and neither is loading the dump into the
existing database, which keeps what the Rust server wrote:

```bash
docker compose exec postgres dropdb -U mydia mydia
docker compose exec postgres createdb -U mydia mydia
docker compose exec -T postgres psql -U mydia -v ON_ERROR_STOP=1 mydia < mydia.sql
```

## Report a problem

[Open an issue](https://github.com/getmydia/mydia/issues), and include the version from `docker compose exec mydia /app/bin/mydia --version`.
