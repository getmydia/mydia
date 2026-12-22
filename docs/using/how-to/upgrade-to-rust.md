# Upgrade to the Rust server

Mydia Server has been rewritten in Rust. It uses the same database, the same
settings and the same player as the Elixir server, which ends with version 0.21.

- `master` and `master-pg` are the Rust server now. The next release will be too;
  until then `latest` stays on 0.21.
- These images are for x86-64 (amd64) only. Releases are also built for arm64.
- One image covers both databases. The `-pg` tags are the same image with
  PostgreSQL as the default database.
- `next`, the tag the Rust server was previewed under, still works and is the
  same image as `master`.
- On NixOS, the flake's module runs the Rust server. The steps are in
  [NixOS deployment](nixos.md#upgrade-from-021).

## Before you switch

1. **Run 0.21 once.** The Rust server opens a database only if the last Elixir
   release has brought it up to date:

    ```yaml
    image: ghcr.io/getmydia/mydia:0.21
    ```

    Use `0.21-pg` with PostgreSQL. Start it, wait until the web interface
    loads, then stop it. If you skip this step the Rust server refuses to start
    and says which migrations are missing. It does not change the database.

2. **Back up `/config` while Mydia is stopped.** With PostgreSQL, also dump the
   database. See [Backup and restore](backup-restore.md).

    ```bash
    docker compose stop mydia
    cp -a ./config/mydia ./config/mydia-before-rust

    # PostgreSQL only
    docker compose exec -T postgres pg_dump -U mydia mydia > mydia.sql
    ```

## Try it on a copy first

Run the Rust server on the copy, on another port, with your own server stopped
or its download client and automatic searches turned off in the copy. Two
servers with the same settings would both download and import.

```bash
cp -a ./config/mydia-before-rust ./config/mydia-copy
```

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

Add `stop_grace_period: 30s` to the service as well. Stopping can wait up to 15
seconds for a running job, and Docker kills a container after 10 by default.

Volumes, ports, `PUID`/`PGID`, GPU devices and the capabilities for the built-in
VPN stay as they are. People have to sign in again in the web interface.

## Go back

Stop the container, restore the backup from before the switch, and put the old
image back (`0.21` or `0.21-pg`). Do not start the Elixir server on a database the Rust server has
used: it was not tested, and downloads and imports made since would be
in a state the Elixir server did not write.

```bash
docker compose stop mydia
mv ./config/mydia ./config/mydia-rust
cp -a ./config/mydia-before-rust ./config/mydia
```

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
