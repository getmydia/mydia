# Install on Synology

!!! warning "Not tested on a real device"
    These steps follow the vendor's documentation and have not been tested on a
    real device. [Tell us](https://github.com/getmydia/mydia/issues/new) if a step
    is wrong.

Run Mydia as a project in Container Manager, from DSM's desktop. No SSH is needed.

!!! note "These steps need Mydia 1.0"
    Until 1.0 is released, `:latest` is version 0.21, which does not start with them.
    Use `ghcr.io/getmydia/mydia:master` instead.

## Before you start

- You need DSM 7.2 or later and the **Container Manager** package from Package Center.
  Not every model has it: see **Applied Models** on
  [Synology's page](https://www.synology.com/en-us/dsm/packages/ContainerManager).
- Create the folders first: a shared folder in **Control Panel**, **Shared Folder**, and
  a folder inside it in **File Station**. This page uses these two; change them
  if yours have other names:

    | Folder | Holds | Path |
    |--------|-------|------|
    | `mydia` in the shared folder `docker` | Mydia's database, secret keys and settings | `/volume1/docker/mydia` |
    | The shared folder `media` | Your movies, shows and downloads | `/volume1/media` |

    `volume1` is the first volume. If a folder is on another one, its path starts with
    that volume's number.

    If you start from nothing, also create `library/movies` and `library/tv` in `media`.

- Find the numbers of the DSM user that Mydia should run as. It needs read and write
  access to both folders.

    1. Open **Control Panel**, then **Task Scheduler**.
    2. Click **Create**, **Scheduled Task**, **User-defined script**.
    3. Under **General**, enter a name for the task. Under **Task Settings**, enter
       `id your_user` as the script, with that user's name.
    4. In **Settings** on the Task Scheduler page, turn on **Save output results** and
       choose a folder.
    5. Select the task and run it, then choose **Action**, **View Result**. Note the
       numbers after `uid=` and `gid=`, then delete the task.

Keep downloads and libraries in the one `media` folder. Mydia can then
[hardlink](install-docker-compose.md#hardlink-support) a finished download into the
library instead of copying it.

## Install

1. Open **Container Manager**, then **Project**, and click **Create**.
2. Enter `mydia` as the **Project Name**. As the **Path**, choose the `docker/mydia`
   folder.
3. Under **Source**, choose to create a `docker-compose.yml`, and paste this:

    ```yaml
    services:
      mydia:
        image: ghcr.io/getmydia/mydia:latest
        container_name: mydia
        environment:
          - PUID=1026
          - PGID=100
          - TZ=America/New_York
          - MOVIES_PATH=/media/library/movies
          - TV_PATH=/media/library/tv
          - MYDIA_TORRENT_DOWNLOAD_PATH=/media/downloads
          - MYDIA_GENERATED_DIR=/config/generated
        volumes:
          - /volume1/docker/mydia:/config
          - /volume1/media:/media
        ports:
          - 4000:4000
        restart: unless-stopped
    ```

4. Change these values, and leave the rest as it is:

    | Value | Change it to |
    |-------|--------------|
    | `PUID`, `PGID` | The `uid` and `gid` you noted |
    | `TZ` | Your [time zone](https://en.wikipedia.org/wiki/List_of_tz_database_time_zones) |
    | `/volume1/docker/mydia` | Your config folder. Keep `:/config` after it |
    | `/volume1/media` | Your media folder. Keep `:/media` after it |
    | `library/movies`, `library/tv` | Where your movies and shows are inside the media folder, if you already have them |

5. Skip the **Web Station** step if it appears: Mydia has its own web server. Go to the
   summary, keep the option to start the project when it is done, and click **Done**.
   Container Manager downloads Mydia and starts it.

## Open Mydia

Go to `http://<address>:4000`, with your NAS's address, for example
`http://192.168.1.20:4000`. Create your admin account right away: until you do, anyone
on your network can. If the DSM firewall is on, allow port 4000 first.

## Update

1. In Container Manager, open **Project** and select `mydia`. Choose **Action**,
   **Stop**.
2. In File Station, copy the whole config folder to a safe place. A copy made while Mydia
   runs can be incomplete.
3. Back in the project, choose **Action**, **Clean**. This removes the container, not
   your folders. Do not choose **Delete**, which removes the project.
4. Open **Image** and delete `ghcr.io/getmydia/mydia` if it is still there. Otherwise the
   next step may reuse the old version.
5. Go back to the project and choose **Action**, **Build**. If Mydia is not running
   afterwards, choose **Action**, **Start**.

Container Manager does not tell you about new versions of Mydia: see the
[releases](https://github.com/getmydia/mydia/releases). Your database and
settings are in the config folder, and your media is in its own folder, so both stay.

## If something goes wrong

Open the project in Container Manager and look at the container's log first. To change
a value below, edit the project's **YAML Configurations** and deploy it again.

| Problem | Fix |
|---------|-----|
| `Bind mount failed` | Create that folder in File Station, and check the volume number in the path |
| Mydia says `Cannot write to /media/downloads`, or imports fail with a permission error | Check `PUID` and `PGID`, and give that user read and write access to the shared folder in **Control Panel** |
| Mydia warns that a library folder is missing | Create it, or correct `MOVIES_PATH` and `TV_PATH`. The path in Mydia starts with `/media`, which is your media folder |
| The port is in use | Change `4000:4000` to, for example, `4010:4000` and open port 4010 |
| The log says a secret key is not set | Restore `secrets.json` to the config folder: see [Secret Keys](../reference/environment-variables.md#secret-keys) |

## Next steps

- [Import an existing collection](import-existing-collection.md), or
  [your first movie](../tutorials/first-library-import.md)
- [Connect a download client](connect-download-client.md): Mydia starts with a
  built-in torrent client, and also works with the one you already have
- [Connect an indexer](connect-indexer.md), so that Mydia can find downloads
- [Back up](backup-restore.md) the config folder
