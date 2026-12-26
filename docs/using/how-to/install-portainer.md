# Install on Portainer

Run Mydia as a stack, from Portainer's web page. It takes about 5 minutes. The
screenshots show Portainer Community Edition 2.45.

!!! note "These steps need Mydia 1.0"
    Until 1.0 is released, `:latest` is version 0.21, which does not start with them.
    Use `ghcr.io/getmydia/mydia:master` instead.

## Before you start

You need two folders on the machine that runs Docker, which may not be the one you
are browsing from:

| Folder | Holds | Example |
|--------|-------|---------|
| Config | Mydia's database, secret keys and settings | `/opt/mydia` |
| Media | Your movies, shows and downloads | `/srv/media` |

Mydia needs to write to the media folder. If you start from nothing, create it on that
machine and give it to the user Mydia will run as. `1000:1000` is the `PUID` and `PGID`
you enter below:

```bash
sudo mkdir -p /srv/media/library/movies /srv/media/library/tv
sudo chown -R 1000:1000 /srv/media
```

Keep downloads and libraries inside the one media folder. Mydia can then
[hardlink](install-docker-compose.md#hardlink-support) a finished download into the
library instead of copying it.

## Install

1. In Portainer, choose your environment, open **Stacks** and click **Add stack**.

    ![The Stacks page in Portainer, with the Add stack button at the top right](../../assets/install/portainer/stacks.webp)

2. Enter `mydia` as the name, keep **Web editor** selected, and paste this:

    ```yaml
    services:
      mydia:
        image: ghcr.io/getmydia/mydia:latest
        container_name: mydia
        environment:
          - PUID=1000
          - PGID=1000
          - TZ=America/New_York
          - MOVIES_PATH=/media/library/movies
          - TV_PATH=/media/library/tv
          - MYDIA_TORRENT_DOWNLOAD_PATH=/media/downloads
          - MYDIA_GENERATED_DIR=/config/generated
        volumes:
          - /opt/mydia:/config
          - /srv/media:/media
        ports:
          - 4000:4000
        restart: unless-stopped
    ```

3. Change these values, and leave the rest as it is:

    | Value | Change it to |
    |-------|--------------|
    | `/opt/mydia` | Your config folder. Keep `:/config` after it |
    | `/srv/media` | Your media folder. Keep `:/media` after it |
    | `PUID`, `PGID` | The user and group that own your media folder. `1000` is the first user on most Linux systems |
    | `TZ` | Your [time zone](https://en.wikipedia.org/wiki/List_of_tz_database_time_zones) |
    | `library/movies`, `library/tv` | Where your movies and shows are inside the media folder, if you already have them |

    ![The web editor with Mydia's stack pasted in](../../assets/install/portainer/editor.webp)

    !!! warning "Use full paths"
        In Portainer, a path such as `./config` does not point to a folder next to
        your Compose file. Start both folders with `/`.

4. Click **Deploy the stack** below the editor. Portainer downloads Mydia, which can
   take a few minutes, and then lists the running container.

    ![The Mydia stack with its container running](../../assets/install/portainer/running.webp)

## Open Mydia

Go to `http://<address>:4000`, with the address of the machine that runs Docker, for
example `http://192.168.1.20:4000`. Create your admin account right away: until you
do, anyone on your network can.

![Mydia's first page, which creates the admin account](../../assets/install/setup.webp)

## Update

1. Open **Stacks**, then `mydia`. Click **Stop this stack**, copy the whole config folder
   to a safe place, and click **Start this stack**. A copy made while Mydia runs can be
   incomplete.
2. Open the **Editor** tab.
3. Click **Update the stack**, turn on **Re-pull image and redeploy**, and confirm.

Your database and settings are in the config folder, and your media is in its own folder, so both stay.

## If something goes wrong

Open the container from the stack's page and look at its **Logs** first.

| Problem | Fix |
|---------|-----|
| `port is already allocated` when deploying | Something else uses port 4000. Change `4000:4000` to, for example, `4010:4000` and open port 4010 |
| Mydia says `Cannot write to /media/downloads`, or imports fail with a permission error | The user in `PUID` and `PGID` must own the media folder, or be allowed to write to it |
| Mydia warns that a library folder is missing | Create it, or correct `MOVIES_PATH` and `TV_PATH`. The path in Mydia starts with `/media`, which is your media folder |
| The library is empty although the folder has files | The path before `:/media` is wrong, or it is on another machine than Docker |
| `mount denied` or `not shared from the host` | Docker Desktop only reaches folders shared with it. Add the folder in Docker Desktop's settings |
| The log says a secret key is not set | Restore `secrets.json` to the config folder: see [Secret Keys](../reference/environment-variables.md#secret-keys) |

## Next steps

- [Import an existing collection](import-existing-collection.md), or
  [your first movie](../tutorials/first-library-import.md)
- [Connect a download client](connect-download-client.md): Mydia starts with a
  built-in torrent client, and also works with the one you already have
- [Connect an indexer](connect-indexer.md), so that Mydia can find downloads
- [Back up](backup-restore.md) the config folder
