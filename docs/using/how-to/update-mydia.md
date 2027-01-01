# Updating Mydia

This guide covers updating an existing Mydia installation, tracking pre-release builds, and pinning to a specific version.

!!! warning "Back up before you upgrade"
    Mydia applies pending migrations on startup. On SQLite it snapshots the
    database first, beside the original, which covers a migration going wrong but
    not the disk it lives on. On PostgreSQL it takes no backup at all. Take your
    own before pulling a new image. See
    [Backing Up and Restoring](backup-restore.md).

Without Docker, Mydia can update itself: see [Install without Docker](install-binary.md#update).

## Via Docker Compose

```bash
docker compose pull
docker compose up -d
```

## Via Docker CLI

```bash
docker stop mydia
docker rm mydia
docker pull ghcr.io/getmydia/mydia:latest
# Run your docker run command again
```

Migrations run automatically on startup, after Mydia snapshots the SQLite
database (see [Backing Up and Restoring](backup-restore.md)). Your data in
`/config` is preserved.

## Testing Pre-release Builds

Mydia publishes three rolling tags: `:latest` (stable releases), `:beta` (prereleases) and `:master` (rebuilds on every merge to the main branch). Track `:beta` or `:master` to try changes before they reach a stable release:

```yaml
services:
  mydia:
    image: ghcr.io/getmydia/mydia:master
```

!!! warning "`:beta` and `:master` are the Rust server"
    `:latest` is still the Elixir server (0.21). You can switch to `:master` from any
    version; the first beta, `1.0.0-beta.1`, needs a database from 0.21.
    The first start upgrades the database and can take a few minutes on a large
    library. Read [Upgrade to the Rust server](upgrade-to-rust.md) first: to go back
    you need a backup from before the switch.

With PostgreSQL, use the `-pg` variant, exactly as with the stable tags. It is the
same image with `DATABASE_TYPE=postgres` as the default:

```yaml
services:
  mydia:
    image: ghcr.io/getmydia/mydia:master-pg
```

All of these tags are multi-arch: they run on x86-64 (amd64) and arm64.

The `:master` tag:

- May contain experimental features
- May have breaking changes
- Not recommended for production
- Moves only when a change passes its tests
- Is not covered by release notes, so read the commit log if something changes under you

Looking for player betas instead? See [Try beta builds](beta-builds.md), which covers every platform.

## Version Pinning

Pin to a specific version for stability:

```yaml
services:
  mydia:
    image: ghcr.io/getmydia/mydia:0.21.0
```

Pinned tags come in both database flavours (`0.21.0` for SQLite, `0.21.0-pg` for
PostgreSQL) and both are multi-arch. Partial pins work too: `0.21` follows the
latest patch on that minor, and `0` follows the latest release in that major.
