# Install on Unraid

!!! warning "Not tested on a real device"
    These steps follow the vendor's documentation and have not been tested on a
    real device. [Tell us](https://github.com/getmydia/mydia/issues/new) if a step
    is wrong.

Run Mydia as a Docker container, from Unraid's web page. The steps are for Unraid 7.

!!! note "These steps need Mydia 1.0"
    Until 1.0 is released, `:latest` is version 0.21, which does not start with them.
    Use `ghcr.io/getmydia/mydia:master` instead.

## Before you start

- Docker must be on: **Settings**, then **Docker**, with **Enable Docker** set to **Yes**.
- Choose the share that holds your movies, shows and downloads. This page calls it
  `media`, which is `/mnt/user/media`. Use your own share's name instead.

Keep downloads and libraries in that one share. Mydia can then
[hardlink](install-docker-compose.md#hardlink-support) a finished download into the
library instead of copying it. This needs **Tunable (support Hard Links)** set to
**Yes** under **Settings**, **Global Share Settings**. You can only change it while the
array is stopped.

If you start from nothing, create the folders `library/movies` and `library/tv` in the
share, for example from your computer over the network.

## Install

1. Open the **Docker** tab and click **Add Container**.
2. Fill in the first fields:

    | Field | Value |
    |-------|-------|
    | Name | `mydia` |
    | Repository | `ghcr.io/getmydia/mydia:latest` |
    | Network Type | Bridge |

3. Click **Add another Path, Port, Variable, Label or Device** once for each row
   below. Choose the **Config Type**, enter any **Name** you like, such as `Config`,
   fill in the two values, and click **Add**.

    | Config Type | First value | Second value |
    |-------------|-------------|--------------|
    | Path | Container Path `/config` | Host Path `/mnt/user/appdata/mydia` |
    | Path | Container Path `/media` | Host Path `/mnt/user/media` |
    | Port | Container Port `4000` | Host Port `4000` |
    | Variable | Key `PUID` | Value `99` |
    | Variable | Key `PGID` | Value `100` |
    | Variable | Key `MOVIES_PATH` | Value `/media/library/movies` |
    | Variable | Key `TV_PATH` | Value `/media/library/tv` |
    | Variable | Key `MYDIA_TORRENT_DOWNLOAD_PATH` | Value `/media/downloads` |
    | Variable | Key `MYDIA_GENERATED_DIR` | Value `/config/generated` |

    `99` and `100` are Unraid's usual `nobody` user and `users` group. If your movies and shows are elsewhere in the share, change the last part
    of `MOVIES_PATH` and `TV_PATH`: `/mnt/user/media/Films` is `/media/Films` here.

4. Optional: turn on **Advanced View** at the top right and set **WebUI** to `http://[IP]:[PORT:4000]/`,
   so that the container's menu has a link to Mydia.
5. Click **Apply** at the bottom. Unraid downloads Mydia and starts it. Click **Done**
   when it has finished.

## Open Mydia

Go to `http://<address>:4000`, with your server's address, for example
`http://192.168.1.20:4000`. Create your admin account right away: until you do, anyone
on your network can.

## Update

1. On the **Docker** tab, click Mydia's icon, then **Stop**. Copy the whole
   `/mnt/user/appdata/mydia` folder to a safe place, then click the icon and **Start**.
   A copy made while Mydia runs can be incomplete.
2. Click **Check for Updates**.
3. If there is one for Mydia, click **apply update** beside it and confirm.

Your database and settings are in the config folder, and your media is in its own folder, so both stay.

## If something goes wrong

Look at the log first: on the **Docker** tab, click Mydia's icon, then **Logs**. To
change a value below, click the icon, then **Edit**, and finish with **Apply**.

| Problem | Fix |
|---------|-----|
| The container does not start because the port is in use | Change **Host Port** to another number, such as `4010`, and open that one. Keep **Container Port** at `4000` |
| Mydia says `Cannot write to /media/downloads`, or imports fail with a permission error | Check that `PUID` is `99` and `PGID` is `100`, and that the share's files belong to them. Files that another container created may belong to a different user |
| Mydia warns that a library folder is missing | Create it, or correct `MOVIES_PATH` and `TV_PATH`. The path in Mydia starts with `/media`, which is your media folder |
| Imports copy files instead of hardlinking | Downloads and library must be in the same share, reached through the one `/media` path. A second path for downloads breaks this, even in the same share |
| The library is empty although the share has files | **Host Path** for `/media` is wrong, or `MOVIES_PATH` and `TV_PATH` do not match your folders |
| The log says a secret key is not set | Restore `secrets.json` to the config folder: see [Secret Keys](../reference/environment-variables.md#secret-keys) |

## Next steps

- [Import an existing collection](import-existing-collection.md), or
  [your first movie](../tutorials/first-library-import.md)
- [Connect a download client](connect-download-client.md): Mydia starts with a
  built-in torrent client, and also works with the one you already have
- [Connect an indexer](connect-indexer.md), so that Mydia can find downloads
- [Back up](backup-restore.md) the config folder
