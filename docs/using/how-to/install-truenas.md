# Install on TrueNAS

Run Mydia as a custom app, from the TrueNAS web page. It takes about 10 minutes. The
steps and screenshots are for TrueNAS 25.10.

!!! note "These steps need Mydia 1.0"
    Until 1.0 is released, `:latest` is version 0.21, which does not start with them.
    Use `ghcr.io/getmydia/mydia:master` instead.

## Before you start

- Apps need a pool. If the **Apps** page says **Apps Service Not Configured**, open
  **Configuration**, then **Choose Pool**, and pick one.
- Mydia needs two datasets. This page calls the pool `tank` and the datasets:

    | Dataset | Holds | Path |
    |---------|-------|------|
    | `mydia` | Mydia's database, secret keys and settings | `/mnt/tank/mydia` |
    | `media` | Your movies, shows and downloads | `/mnt/tank/media` |

Keep downloads and libraries in the one `media` dataset, as folders and not as datasets
of their own. Mydia can then [hardlink](install-docker-compose.md#hardlink-support) a
finished download into the library instead of copying it.

## Install

1. Open **Datasets**, select your pool and click **Add Dataset**. Enter `mydia` as the
   name, choose **Apps** as the **Dataset Preset**, and click **Save**. Do the same for
   `media`.

    ![The Add Dataset form with the name media and the Apps preset](../../assets/install/truenas/dataset.webp)

    The preset lets apps write to the dataset. If your media is already in another
    dataset, use that one and [give apps access to it](#give-apps-access-to-a-dataset).

2. If you start from nothing, create the library folders. Open **System**, then
   **Shell**, and run this. It may ask for your TrueNAS password.

    ```bash
    sudo mkdir -p /mnt/tank/media/library/movies /mnt/tank/media/library/tv
    ```

3. Open **Apps** and click **Discover Apps**. Open the **⋮** menu beside **Custom App**
   and choose **Install via YAML**.

    ![The menu beside Custom App with Install via YAML](../../assets/install/truenas/menu.webp)

4. Enter `mydia` as the name, and paste this as the **Custom Config**:

    ```yaml
    services:
      mydia:
        image: ghcr.io/getmydia/mydia:latest
        environment:
          - PUID=568
          - PGID=568
          - TZ=America/New_York
          - MOVIES_PATH=/media/library/movies
          - TV_PATH=/media/library/tv
          - MYDIA_TORRENT_DOWNLOAD_PATH=/media/downloads
          - MYDIA_GENERATED_DIR=/config/generated
        volumes:
          - /mnt/tank/mydia:/config
          - /mnt/tank/media:/media
        ports:
          - 4000:4000
        restart: unless-stopped
    ```

5. Change these values, and leave the rest as it is:

    | Value | Change it to |
    |-------|--------------|
    | `/mnt/tank/mydia` | Your config dataset. Keep `:/config` after it |
    | `/mnt/tank/media` | Your media dataset. Keep `:/media` after it |
    | `TZ` | Your [time zone](https://en.wikipedia.org/wiki/List_of_tz_database_time_zones) |
    | `library/movies`, `library/tv` | Where your movies and shows are inside the media dataset, if you already have them |

    Keep `568` for `PUID` and `PGID`: it is the `apps` user of TrueNAS.

    ![The Install via YAML form with Mydia's config pasted in](../../assets/install/truenas/yaml.webp)

6. Click **Save**. TrueNAS downloads Mydia, which can take a few minutes, and then shows
   it as **Running**.

    ![The Installed page with the Mydia app running](../../assets/install/truenas/running.webp)

## Open Mydia

Go to `http://<address>:4000`, with the address of your TrueNAS, for example
`http://192.168.1.20:4000`. Create your admin account right away: until you do, anyone
on your network can.

![Mydia's first page, which creates the admin account](../../assets/install/setup.webp)

## Update

1. Open **Datasets**, select your config dataset, click **Take Snapshot** on the **Data
   Protection** card, and **Save**.
2. Open **Apps** and select `mydia`. When there is a new version, it says **Update
   available**.
3. Open the **⋮** menu beside **Edit**, choose **Update**, and confirm with **Update**.

Your database and settings are in the config dataset, and your media is in its own dataset, so both stay.

## If something goes wrong

Select `mydia` on the **Apps** page and open its logs, with the last icon beside the
container under **Workloads**.

| Problem | Fix |
|---------|-----|
| Mydia says `Cannot write to /media/downloads`, or imports fail with a permission error | [Give apps access](#give-apps-access-to-a-dataset) to the media dataset |
| Mydia warns that a library folder is missing | Create it as in step 2, or correct `MOVIES_PATH` and `TV_PATH`. The path in Mydia starts with `/media`, which is your media folder |
| Port 4000 is in use | Select `mydia`, click **Edit**, change `4000:4000` to, for example, `4010:4000`, and open port 4010 |
| Imports copy files instead of hardlinking | Downloads and library must be in the same dataset, reached through the one `/media` path |
| The log says a secret key is not set | Restore `secrets.json` to the config dataset: see [Secret Keys](../reference/environment-variables.md#secret-keys) |

### Give apps access to a dataset

Open **Datasets**, select the dataset, and click **Edit** on its **Permissions** card.
Which page opens depends on the dataset:

- **Edit ACL**, for example for a dataset you share over SMB: click **Add Item**, choose
  **User** under **Who** and `apps` as the user, and keep **Modify** as the permission.
  Turn on **Apply permissions recursively**, then click **Save Access Control List**.
- **Edit Permissions**: choose `apps` as the **User** and turn on **Apply User**. Turn on
  **Apply permissions recursively**, then click **Save**. The files then belong to `apps`,
  so check that whoever used them before still can.


## Next steps

- [Import an existing collection](import-existing-collection.md), or
  [your first movie](../tutorials/first-library-import.md)
- [Connect a download client](connect-download-client.md): Mydia starts with a
  built-in torrent client, and also works with the one you already have
- [Connect an indexer](connect-indexer.md), so that Mydia can find downloads
- [Back up](backup-restore.md) the config folder
