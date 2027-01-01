# Installation

The recommended way to run Mydia on Linux is its Docker image. On macOS and
Windows, [install the program](install-binary.md) instead. This guide covers the
container options: architectures, database variants, volumes, and a full stack you
can copy.

[Portainer](install-portainer.md), [TrueNAS](install-truenas.md),
[Unraid](install-unraid.md) and [Synology](install-synology.md) have their own guides.
To run it without Docker, see [Install without Docker](install-binary.md).

Building and running from a source checkout is a development workflow, covered in
[Development Setup](../../contributing/setup.md).

## Prerequisites

| Resource | Minimum | Recommended |
|----------|---------|-------------|
| CPU | 1 core | 2+ cores |
| RAM | 512MB | 1GB+ |
| Disk | 1GB (plus media storage) | SSD storage for the database |

## Supported Architectures

Released images are multi-arch. `ghcr.io/getmydia/mydia:latest` resolves to the
right build for your machine, so you should not need to name an architecture.

| Architecture | Released images |
|:------------:|:---------------:|
| x86-64 (amd64) | Yes |
| arm64 (Apple Silicon, Raspberry Pi 4/5) | Yes |

Per-architecture tags exist as build inputs to the multi-arch manifest, in the form
`<version>-<arch>`, for example `1.4.0-arm64`. They are pinned to one exact version
and are not the tags you want for a normal install.
There is no `amd64-latest` or `arm64-latest`.

## Database Variants

| Image Tag | Default database | Use Case |
|-----------|----------|----------|
| `latest` | SQLite | Simpler setup, single-file database |
| `latest-pg` | PostgreSQL | Existing PostgreSQL infrastructure |

Every release tag comes in both flavours: `latest`/`latest-pg`, `1.4`/`1.4-pg`,
`1.4.0`/`1.4.0-pg`. Pre-releases publish `beta` and `beta-pg` instead of moving
`latest`.

After 0.21 both tags are the same image, which supports both databases: `-pg` only
makes `DATABASE_TYPE=postgres` the default, and you can set that variable yourself
on the plain tag. Up to 0.21 the database is built into the image, so PostgreSQL
needs the `-pg` tag. See [PostgreSQL support](postgresql.md).

## Docker Compose (Recommended)

See [Get Mydia Running](../tutorials/get-mydia-running.md) for a minimal Docker Compose setup.

## Complete Stack Example

A production-ready setup with Mydia, Transmission (torrent client), and Prowlarr (indexer manager).

Mydia 1.0 and later create their own secret keys on the first start. Version 0.21
needs them [set by you](../reference/environment-variables.md#deprecated-names), as
`SECRET_KEY_BASE` and `GUARDIAN_SECRET_KEY`.

```yaml
services:
  # =============================================================================
  # MYDIA - Media Management
  # =============================================================================
  mydia:
    image: ghcr.io/getmydia/mydia:latest
    container_name: mydia
    environment:
      # --- Container Settings ---
      - PUID=1000
      - PGID=1000
      - TZ=America/New_York

      # --- Server Settings ---
      - URL_HOST=mydia.local
      - PORT=4000

      # --- Media Library Paths ---
      - MOVIES_PATH=/media/library/movies
      - TV_PATH=/media/library/tv

      # --- Transmission Download Client ---
      - DOWNLOAD_CLIENT_1_NAME=Transmission
      - DOWNLOAD_CLIENT_1_TYPE=transmission
      - DOWNLOAD_CLIENT_1_ENABLED=true
      - DOWNLOAD_CLIENT_1_HOST=transmission
      - DOWNLOAD_CLIENT_1_PORT=9091
      - DOWNLOAD_CLIENT_1_USERNAME=admin
      - DOWNLOAD_CLIENT_1_PASSWORD=transmission
      - DOWNLOAD_CLIENT_1_CATEGORY=mydia
      - DOWNLOAD_CLIENT_1_DOWNLOAD_DIRECTORY=/media/downloads

      # --- Prowlarr Indexer ---
      - INDEXER_1_NAME=Prowlarr
      - INDEXER_1_TYPE=prowlarr
      - INDEXER_1_ENABLED=true
      - INDEXER_1_BASE_URL=http://prowlarr:9696
      - INDEXER_1_API_KEY=your-prowlarr-api-key-here
    volumes:
      - ./config/mydia:/config
      - /path/to/media:/media
    ports:
      - "4000:4000"
    depends_on:
      - transmission
      - prowlarr
    restart: unless-stopped

  # =============================================================================
  # TRANSMISSION - Torrent Client
  # =============================================================================
  transmission:
    image: lscr.io/linuxserver/transmission:latest
    container_name: transmission
    environment:
      - PUID=1000
      - PGID=1000
      - TZ=America/New_York
      - USER=admin
      - PASS=transmission
    volumes:
      - ./config/transmission:/config
      - /path/to/media/downloads:/media/downloads
    ports:
      - "9091:9091"
      - "51413:51413"
      - "51413:51413/udp"
    restart: unless-stopped

  # =============================================================================
  # PROWLARR - Indexer Manager
  # =============================================================================
  prowlarr:
    image: lscr.io/linuxserver/prowlarr:latest
    container_name: prowlarr
    environment:
      - PUID=1000
      - PGID=1000
      - TZ=America/New_York
    volumes:
      - ./config/prowlarr:/config
    ports:
      - "9696:9696"
    restart: unless-stopped
```

!!! note "Where Transmission saves"
    `DOWNLOAD_CLIENT_1_DOWNLOAD_DIRECTORY` does not tell Transmission where to save. Open
    Transmission at `http://localhost:9091` and set its download folder to
    `/media/downloads`, the folder both containers see.

!!! tip "Getting Your Prowlarr API Key"
    1. Start the stack: `docker compose up -d`
    2. Access Prowlarr at `http://localhost:9696`
    3. Go to **Settings → General** and copy the **API Key**
    4. Update `INDEXER_1_API_KEY` in your compose file
    5. Apply the change: `docker compose up -d mydia` (`docker compose restart` keeps the old value)

## Docker CLI

```bash
docker run -d \
  --name=mydia \
  -e PUID=1000 \
  -e PGID=1000 \
  -e TZ=America/New_York \
  -e URL_HOST=localhost \
  -e PORT=4000 \
  -e MOVIES_PATH=/media/library/movies \
  -e TV_PATH=/media/library/tv \
  -p 4000:4000 \
  -v /path/to/mydia/config:/config \
  -v /path/to/your/media:/media \
  --restart unless-stopped \
  ghcr.io/getmydia/mydia:latest
```

## Volume Mappings

| Volume | Function |
|:------:|----------|
| `/config` | Application data, database, secret keys, and configuration files |
| `/media` | Your media tree, mounted as a single volume |
| `/data` | Optional. Downloads of the built-in torrent client (`/data/downloads`), and generated files such as thumbnails and uploaded posters (`/data/generated`) |

Without a `/data` mount Docker keeps those files in an anonymous volume, which
`docker compose` carries over to a new container but `docker rm` followed by
`docker run` does not. Mount it if you want to keep them.

Mount `/media` once and lay your libraries out underneath it, which is what makes
hardlinking work (see below). The paths in the examples on this page are:

| Path inside the container | Contents |
|---|---|
| `/media/library/movies` | Movies library, set with `MOVIES_PATH` |
| `/media/library/tv` | TV library, set with `TV_PATH` |
| `/media/downloads` | Download client output |

These are conventions, not requirements. Point `MOVIES_PATH` and `TV_PATH` wherever
you like, as long as the paths exist inside the container and Mydia can write to
them.

## Hardlink Support

For optimal storage efficiency, Mydia uses hardlinks when importing media. To enable hardlinks, ensure your downloads and library directories are on the same filesystem:

```yaml
volumes:
  - /path/to/mydia/config:/config
  - /path/to/your/media:/media  # Single mount for downloads AND libraries
```

Organize your host directory structure:

```
/path/to/your/media/
  ├── downloads/          # Download client output
  └── library/
      ├── movies/         # Movies library
      └── tv/             # TV library
```

**Benefits:**

- Instant file operations (no data copying)
- Zero duplicate storage space
- Files remain seeding while available in your library

Two mounts of the same disk are not enough. Docker treats `/downloads` and
`/media` as separate filesystems even when both come from one host drive, so a
hardlink between them fails and Mydia copies instead. The download client must
also report paths under the shared mount: if it still saves to `/downloads`,
Mydia reads the file through that old mount and copies it.

When an import is copied rather than hardlinked, the download's details panel on
the Downloads page says so and explains which of the two cases applies.

## User/Group Identifiers

To avoid permission issues, specify the user `PUID` and group `PGID`:

```bash
id your_user
# Example output: uid=1000(your_user) gid=1000(your_user)
```

Use these values for `PUID` and `PGID` in your container configuration.

## Troubleshooting

### Container Won't Start

1. Check logs: `docker compose logs mydia`
2. If the log names a missing secret key, restore `secrets.json`: see [Secret Keys](../reference/environment-variables.md#secret-keys)
3. Check volume permissions

## Next Steps

- [Managing Libraries](manage-libraries.md) - Configure your media libraries
- [Environment Variables](../reference/environment-variables.md) - Complete configuration reference
