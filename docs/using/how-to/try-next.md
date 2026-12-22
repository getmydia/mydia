# Try the next server

The next version of Mydia Server is a rewrite in Rust. It uses the same
database, the same settings and the same player as the current server, and it is
published as its own image tag: `ghcr.io/getmydia/mydia:next`.

It is a preview. Expect bugs, and keep a backup you can go back to.

- The image is for x86-64 (amd64) only.
- One image covers both databases. There is no `next-pg`: with PostgreSQL,
  `DATABASE_TYPE=postgres` must be set, even if your `-pg` image worked without.
- `next` moves with every change that passes its tests. To stay on one build,
  use its `next-<commit>` tag. Every change gets such a tag, tested or not, so
  pick one that `next` has pointed to.

## Before you switch

1. **Run the newest development image once.** The next server opens a database
   only if the current server has brought it fully up to date, and right now
   that means the `master` image rather than the latest release:

    ```yaml
    image: ghcr.io/getmydia/mydia:master
    ```

    Use `master-pg` with PostgreSQL. Start it, wait until the web interface
    loads, then stop it. If you skip this step the next server refuses to start
    and says which migrations are missing. It does not change the database.

    `master` can also be ahead of `next` for a while. The next server then
    refuses to start and says the database was migrated by a newer Mydia: wait
    for the next `next` build.

2. **Back up `/config` while Mydia is stopped.** With PostgreSQL, also dump the
   database. See [Backup and restore](backup-restore.md).

    ```bash
    docker compose stop mydia
    cp -a ./config/mydia ./config/mydia-before-next
    ```

## Try it on a copy first

Run the next server on the copy, on another port, with your own server stopped
or its download client and automatic searches turned off in the copy. Two
servers with the same settings would both download and import.

```bash
cp -a ./config/mydia-before-next ./config/mydia-copy
```

!!! danger "PostgreSQL: copy the database too"
    Copying `/config` does not copy a PostgreSQL database. With your usual
    `DATABASE_NAME` the next server would upgrade and use your real one. Restore
    your dump into a second database first, and give the copy its name:

    ```bash
    docker compose exec postgres createdb -U mydia mydia_next
    docker compose exec -T postgres psql -U mydia mydia_next < mydia.sql
    ```

```yaml
services:
  mydia-next:
    image: ghcr.io/getmydia/mydia:next
    environment:
      # Everything your current service has, including both secrets
      - SECRET_KEY_BASE=...
      - GUARDIAN_SECRET_KEY=...
      # PostgreSQL only: the second database, never your real one
      # - DATABASE_TYPE=postgres
      # - DATABASE_NAME=mydia_next
    volumes:
      - ./config/mydia-copy:/config
      - /path/to/media:/media:ro
    ports:
      - "4001:4000"
```

Keep `SECRET_KEY_BASE` and `GUARDIAN_SECRET_KEY` unchanged. Two-factor secrets
are encrypted with the first, and signed-in devices are recognized by the second.

## Switch

Change only the image, then pull and start:

```yaml
image: ghcr.io/getmydia/mydia:next
```

```bash
docker compose pull mydia
docker compose up -d mydia
docker compose logs -f mydia
```

Add `stop_grace_period: 30s` to the service as well. Stopping can wait up to 15
seconds for a running job, and Docker kills a container after 10 by default.

Volumes, ports, `PUID`/`PGID`, GPU devices and the capabilities for the built-in
VPN stay as they are. People have to sign in again in the web interface.

## Go back

Stop the container, restore the backup from before the switch, and put the old
image back. Do not start the old server on a database the next server has
used: it was not tested, and downloads and imports made since would be
in a state the old server did not write.

```bash
docker compose stop mydia
mv ./config/mydia ./config/mydia-next
cp -a ./config/mydia-before-next ./config/mydia
```

## Report a problem

[Open an issue](https://github.com/getmydia/mydia/issues), say that you run
`next`, and include the version from `docker compose exec mydia /app/bin/mydia --version`.
