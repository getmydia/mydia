# Get Mydia Running

By the end of this tutorial, Mydia will be running with a working admin account and two empty libraries (movies and TV shows), ready for media. It takes about 10 minutes.

## Where are you installing?

This tutorial uses Docker Compose on the command line. If your server has a web page for
running apps, use its own guide instead, then come back for
[your first movie](first-library-import.md).

| Your system | Guide |
|-------------|-------|
| Portainer | [Install on Portainer](../how-to/install-portainer.md) |
| TrueNAS | [Install on TrueNAS](../how-to/install-truenas.md) |
| Unraid | [Install on Unraid](../how-to/install-unraid.md) |
| Synology | [Install on Synology](../how-to/install-synology.md) |
| Linux, macOS or Windows without Docker | [Install without Docker](../how-to/install-binary.md) |
| Any system with Docker Compose | Stay on this page |

!!! note "These steps need Mydia 1.0"
    Until 1.0 is released, `:latest` is version 0.21, which does not start with them.
    Use `ghcr.io/getmydia/mydia:master` instead.

## Prerequisites

- Docker and Docker Compose installed
- A directory for Mydia configuration
- A directory for your media files

## Step 1: Create the Library Folders

Create the two folders that Mydia will use as libraries, inside your media directory.
Replace `/path/to/your/media` with that directory, here and in the next step:

```bash
mkdir -p /path/to/your/media/library/movies /path/to/your/media/library/tv
```

## Step 2: Create Docker Compose File

Create a `docker-compose.yml` file:

```yaml
services:
  mydia:
    image: ghcr.io/getmydia/mydia:latest
    container_name: mydia
    environment:
      - PUID=1000
      - PGID=1000
      - TZ=America/New_York
      - URL_HOST=localhost
      - PORT=4000
      - MOVIES_PATH=/media/library/movies
      - TV_PATH=/media/library/tv
      - MYDIA_TORRENT_DOWNLOAD_PATH=/media/downloads
      - MYDIA_GENERATED_DIR=/config/generated
    volumes:
      - /path/to/mydia/config:/config
      - /path/to/your/media:/media
    ports:
      - 4000:4000
    restart: unless-stopped
```

This uses SQLite, Mydia's default database, so there's no extra database service to set up.

Replace the placeholder values:

- `/path/to/mydia/config` - Directory for Mydia configuration and database
- `/path/to/your/media` - Your media directory

## Step 3: Start Mydia

```bash
docker compose up -d
```

On its first start Mydia generates its secret keys and saves them in `secrets.json` in
the configuration directory. Keep that file with your backups: see
[Secret Keys](../reference/environment-variables.md#secret-keys).

## Step 4: Create Your Admin Account

Open your browser and navigate to `http://localhost:4000`.

On first visit, Mydia walks you through creating the initial admin user: set a password of your own, or generate a secure one that's shown once on screen. Submit the form and Mydia creates the account and logs you in.

A short guided setup follows: pick a theme, choose your country and what Home shows, and connect the Mydia player to a phone or TV if you want to. Every step can be skipped, and you can run it again later from your profile. Because the compose file already names your movies and TV folders, it does not ask for them here.

Finish the last step and you land on the dashboard, where **Finish setting up** lists what an admin usually does next: a library, a download client, an indexer, and an account for someone else.

You now have Mydia running with an admin account and two empty libraries. Continue to [Import Your First Movie](first-library-import.md) to bring a file in and watch Mydia match it.
