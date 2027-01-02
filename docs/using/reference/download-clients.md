# Download Clients Reference

Complete reference of the download client types Mydia supports.

Mydia supports the following client types. All are configurable via the Admin UI, environment variables, or a YAML config file.

## Torrent Clients

| Client | Type value | Protocol | Features |
|--------|------------|----------|----------|
| qBittorrent | `qbittorrent` | HTTP API | Categories, labels, seeding |
| Transmission | `transmission` | RPC | Categories, seeding |
| rqbit | `rqbit` | HTTP API | Lightweight torrent client, seeding |
| rTorrent | `rtorrent` | XML-RPC | Categories, seeding |
| Blackhole | `blackhole` | Watch directory | Drops `.torrent` and `.magnet` files for an external client to pick up |

## Built-in

Mydia bundles rqbit and runs it for you, so a fresh install can download
torrents with no client to set up. It appears in **Admin > Configuration > Clients**
as a panel named **Built-in torrent client** that shows its status.

### Set it up from the UI

The built-in client is set from **Admin > Configuration > Clients**, and its VPN
from the **Built-in VPN** row in **Admin > System > Settings**. Changes apply without restarting the
container.

1. Open **Admin > Configuration > Clients** and press **Configure** on the
   **Built-in torrent client** panel.
   When the client is off the panel still shows, with the reason and an
   **Enable** button.
2. Under **Run the built-in client**, choose Automatic, On or Off, and set the
   download path and listen port. State path and API port are under Advanced.
3. In **Admin > System > Settings**, edit the **Built-in VPN** row, turn on
   **Use the VPN**, pick your provider and VPN type, and enter your credentials. Add a server country, region, city or hostname if
   you want to choose where you connect, and turn on port forwarding if your
   provider offers it. Lists are comma-separated.
4. Save. The panel shows each step: applying, connecting, leak check, then
   running with the VPN's public IP and forwarded port. If something fails, it
   names the reason and what to fix.

Each field shows where its value comes from: **ENV** when a container
environment variable sets it, **DB** when you saved it in the UI, or Default.
An ENV field is read-only in the UI, and the form names the variable.
Environment variables win over the UI, so you can keep secrets out of the
database by setting them there. Secrets you save (the OpenVPN password and the
WireGuard private key) are never shown again; the form shows "Saved" and a
Replace button.

What the UI cannot do is give the container the permissions the VPN needs
(`NET_ADMIN`, `SYS_ADMIN` and the tun device). When one is missing, the VPN
cannot be turned on, and its form shows the exact lines to add to your compose
file. Recreate the
container after adding them.

Some providers need files or keys the form cannot take, such as a client
certificate. The form lists the variables to set for those, named
`MYDIA_VPN_<NAME>` (see
[Environment Variables](environment-variables.md#built-in-torrent-client)).

Two changes ask you to confirm first: turning the client off while downloads
are active (the dialog says how many), and turning the VPN off while the client
runs, since torrents would then use this server's real IP. A new download path
applies to new grabs; torrents already running finish where they started.

### How it behaves

- **Auto-enable.** A new install turns it on: the rqbit binary is installed
  (it is in the Docker image) and no download client of any kind is
  configured yet. Once on, it stays on after restarts and after you add
  clients of your own, until you turn it off (in the UI or with
  `MYDIA_TORRENT_ENABLED=false`). An existing install that already has a
  client, Usenet included, keeps it off until you choose On in the UI or set
  `MYDIA_TORRENT_ENABLED=true`.
- **Reserved name.** The client is listed as "Built-in", and no other client
  may use that name. If an existing client already has it (a database row from
  before the name was reserved, or a `DOWNLOAD_CLIENT_<N>_NAME` of `Built-in`),
  the built-in client stays off, even when you turn it on, and logs why.
  Rename that client, then save the built-in client's settings again or restart.
- **Download path.** `/media/downloads` by default, so an import can hardlink
  the file when your libraries are in the same `/media` volume. To use another
  folder, set `MYDIA_TORRENT_DOWNLOAD_PATH`. In a container without a volume
  for `/media`, downloads end up in an unnamed Docker volume. Torrent state
  lives in `/config/rqbit`.

  Up to 1.0.0 the default was `/data/downloads`. An install that never set a
  path and has that folder keeps using it. To move to the new default, set
  `MYDIA_TORRENT_DOWNLOAD_PATH=/media/downloads`: torrents you already have stay
  in the old folder, and new ones go to the new one.
- **Remove After Import.** Under **Seeding** in the client's settings. When it
  is on, an imported torrent is deleted with its files when its seeding limit
  is reached, or right after the import without one. Your library keeps its
  copy. It works as on [every other client](../how-to/connect-download-client.md#remove-after-import),
  also applies to torrents imported before you turned it on, including ones
  you resumed by hand, and is off by default. A torrent imported before you
  updated to 1.0 goes only when a seeding limit is reached, so without one it
  stays.
- **Seeding limit.** Set a seed ratio, a seed time in minutes, or both; the
  limit is reached when either is. The torrent is then paused, or removed if
  Remove After Import is on and it has been imported. Without a limit,
  torrents seed forever, or until the import with Remove After Import on. If
  you resume a paused torrent yourself, Mydia leaves it running. A tracker's
  own minimum ratio or seed time has to be met as well, so a limit never
  shortens it, and a private torrent whose tracker rules Mydia does not know is
  never removed automatically. Seed time is the time Mydia
  has seen the torrent seeding, not the time since it finished, so setting a
  seed time never pauses or removes a long-finished torrent at once.
- **File selection.** Mydia skips the files it would not import (samples,
  trailers, extras and anything that is not a video or subtitle) and keeps
  the videos and subtitles. It normally chooses before adding the torrent,
  which also skips season-pack episodes you already have (see "Only the files
  Mydia needs" below). If it could not read the file list then, or chose to
  keep every file, it skips the junk as soon as the list is known. If a torrent has no importable video,
  everything is downloaded. Open a download in Downloads to see its Files
  panel and tick or untick files yourself; your choice replaces the automatic
  one and stays until the download is imported. At least one video file must
  stay ticked.
- **Speed limits.** Download and upload limits, in KiB/s, are in the client's
  settings (**Configure**). Leave a field blank for no limit; the lowest limit is
  16 KiB/s, since the engine moves data in 16 KiB blocks. A change restarts the
  engine within a few seconds, and torrents resume where they were.
- **No web UI.** The engine has no web interface of its own, so the Downloads
  page shows no "Open" button for it. Mydia's Downloads page is where you
  manage its torrents.
- **VPN (experimental).** Mydia runs gluetun in a network namespace of its
  own that tunnels the built-in client by default. The VPN has its own row in
  **Admin > System > Settings** and runs without the built-in client. To keep
  torrents on the direct connection while the VPN stays up, turn off **Route
  torrent traffic through the VPN** in the client's settings
  (`MYDIA_TORRENT_THROUGH_VPN=false`). With torrents through the VPN, the
  engine starts once the VPN is up and a leak check passes, and stops when it
  drops; changing any VPN setting runs the same checks again before the engine
  resumes. With torrents on the direct connection, the engine starts without
  waiting for the VPN and keeps running when it drops. The panel shows the VPN
  state, public IP, forwarded port and the reason for any failure.

### Only the files Mydia needs

These features apply to rqbit only, not to the other clients. This section and
the next one cover both the built-in client and a rqbit instance you run
yourself.

When the built-in client (or a rqbit instance you run yourself) adds a torrent,
Mydia first reads its file list and downloads only the files it will import.
For a season pack, episodes your library already has are skipped, unless your
search asked for that episode specifically. Samples, trailers, extras, and
files like `.nfo` or `.txt` are left out. Subtitles are kept, except those
for episodes that are skipped. A video Mydia cannot match to the show is kept too, so an oddly named
release still gets imported rather than silently dropped. Samples and junk
are judged by the same rules as the built-in client's file selection above.
You can still change the choice in the download's Files panel. If Mydia
cannot read the file list, or cannot choose from it, a rqbit you run yourself
downloads everything, and the built-in client falls back to skipping only the
junk once the torrent's file list is known.

Because only part of the torrent is downloaded, it also seeds only the pieces
it holds. On a private tracker, a partial pack contributes less to the swarm
than a complete one. Seeding limits and observed seed time still work the same.

### Episodes arrive as they finish

When a season pack is downloading, Mydia imports each episode as soon as its
file is complete instead of waiting for the whole pack. You will see episodes
appear in the library while the download is still running. The files are
hardlinked or copied, so the torrent keeps seeding them. When the download
finishes, Mydia imports whatever is left and then handles the torrent as it
normally would. If an early import fails for a file, that file is retried at
the end. Files whose episode cannot be told from the name, and multi-episode
files, wait for the full import.

### Disk space

The built-in client keeps some space free on the volume it downloads to, 5 GB
by default. When you grab a release, Mydia checks that the files it will
download fit while leaving that reserve, and refuses the grab with a message
saying how much it needs and how much is free. While downloads run, the client
pauses when free space drops below the reserve, and an alert on the Downloads
page and the Clients page says so. It resumes once space frees up.

Set the reserve in gigabytes under Configure in the built-in client's panel, or
with `MYDIA_TORRENT_MIN_FREE_SPACE_GB`. `0` turns the check off. It applies to
the built-in client only, not to other download clients.

### Set it up with environment variables

Every setting has an environment variable that overrides the UI; they are
listed under
[Environment Variables](environment-variables.md#built-in-torrent-client).
Use them when you manage the container from a compose file. The VPN needs
the container permissions shown below either way.

Both examples need `NET_ADMIN`, `SYS_ADMIN` and the tun device. The VPN runs
in its own network namespace inside the container, so you can use
`network_mode: host` with it and keep direct remote-access connections (see
[Player Access](../how-to/remote-access.md#running-with-the-built-in-vpn)).
Bridge networking works too. `init: true` adds an init process that reaps a VPN
process left behind when gluetun restarts.

ProtonVPN with WireGuard and port forwarding:

```yaml
services:
  mydia:
    image: ghcr.io/getmydia/mydia:latest
    init: true
    network_mode: host
    cap_add:
      - NET_ADMIN
      - SYS_ADMIN
    devices:
      - /dev/net/tun:/dev/net/tun
    environment:
      MYDIA_VPN_SERVICE_PROVIDER: protonvpn
      MYDIA_VPN_VPN_TYPE: wireguard
      MYDIA_VPN_WIREGUARD_PRIVATE_KEY: ${PROTON_WIREGUARD_KEY}
      MYDIA_VPN_VPN_PORT_FORWARDING: "on"
      MYDIA_VPN_SERVER_COUNTRIES: Netherlands
```

Private Internet Access with OpenVPN:

```yaml
services:
  mydia:
    image: ghcr.io/getmydia/mydia:latest
    init: true
    network_mode: host
    cap_add:
      - NET_ADMIN
      - SYS_ADMIN
    devices:
      - /dev/net/tun:/dev/net/tun
    environment:
      MYDIA_VPN_SERVICE_PROVIDER: pia
      MYDIA_VPN_OPENVPN_USER: ${PIA_USER}
      MYDIA_VPN_OPENVPN_PASSWORD: ${PIA_PASSWORD}
      MYDIA_VPN_SERVER_REGIONS: Netherlands
```

`pia` is short for gluetun's `private internet access`. Either value works.

## Usenet Clients

| Client | Type value | Protocol | Features |
|--------|------------|----------|----------|
| SABnzbd | `sabnzbd` | HTTP API | Categories, priorities |
| NZBGet | `nzbget` | JSON-RPC | Categories, priorities |

## Debrid Services

| Client | Type value | Providers |
|--------|------------|-----------|
| Debrid | `debrid` | `real_debrid`, `all_debrid`, `premiumize`, `tor_box` |

## Configuration Fields

These fields appear when adding or editing a client in the Admin UI. Not every field applies to every client type; see the per-client notes in [Connecting a Download Client](../how-to/connect-download-client.md) for which ones a given type uses.

| Option | Description | Example |
|--------|-------------|---------|
| Name | Display name | `qBittorrent` |
| Type | Client type | `qbittorrent` |
| Host | Hostname or IP | `192.168.1.100` |
| Port | Client port | `8080` |
| Username | Auth username | `admin` |
| Password | Auth password | `secret` |
| API Key | API key (SABnzbd, debrid, qBittorrent 5.2+). For SABnzbd, use the API Key from Config > General, not the NZB Key: the NZB Key can add downloads but cannot read the queue, so progress and imports never update. | `abc123` |
| Provider | Debrid provider (debrid only) | `real_debrid` |
| SSL | Connect over HTTPS | `true` |
| URL Base | Path prefix, when the client sits behind a reverse proxy | `/qbittorrent` |
| Web UI URL | Optional. The address the Downloads page opens for this client | `https://qbt.example.com` |
| Categories | Category for each content type (Movies, TV Shows, Music). qBittorrent, Transmission, rTorrent, SABnzbd and NZBGet | `mydia` |
| Watch Folder, Completed Folder | Blackhole only, both required | `/downloads/watch` |
| Priority | Client priority | `1` |
| Download Directory | The folder the client saves in, as Mydia sees it, or where Mydia saves files it fetches (debrid, seedbox). [It does not change where the client saves](../how-to/connect-download-client.md#download-directory) | `/downloads` |
| External torrents | How Mydia treats torrents it did not add (qBittorrent, Transmission, rqbit). The ones it does not match are listed under [Unmatched](#unmatched-torrents) | - |
| Remove After Import | Remove the download from the client once it is imported. [Torrents may seed first](../how-to/connect-download-client.md#remove-after-import) | `false` |
| Stalled timeout | Minutes without progress before a download is flagged as stalled | `60` |

## Unmatched Torrents

The **Unmatched** tab of the Downloads page lists the torrents in qBittorrent, Transmission and rqbit that are not matched to a title in your library, whether you added them to the client yourself or Mydia could not tell what they are. Nothing is wrong with them, and nothing is imported from one until it is matched.

Mydia looks at them every 2 minutes. When a torrent clearly belongs to a title in your library, Mydia matches and imports it by itself, unless the client's **External torrents** setting says otherwise. Torrents that may belong to a title are listed first. To match one by hand, select **Match…**, then pick a suggestion or search your library.

The **Issues** tab is for downloads that have a title but went wrong, such as a failed download or import.

## Seeding After Import

The **Imported** view of the Downloads page lists every imported download that is still in a client, and the number on its button is how many there are. Finished Usenet downloads that their client still holds are listed too. Delete the ones you no longer need from there, or remove them all from their clients with **Clear completed** in the **More actions** menu. A download leaves the view once its client no longer has it, and stays in the **History** tab.

Each torrent is labelled **Seeding** or **Paused**, and the view can show only one of the two. **Pause seeding** stops the upload and keeps the torrent and its files, and **Resume seeding** starts it again.

**Pause seeding** is not offered for qBittorrent, Transmission and rTorrent while **Remove After Import** is on, because Mydia removes a stopped torrent from those clients, files included.

## Import History

The **History** tab of the Downloads page lists everything Mydia imported from a download client, newest first, whether or not the torrent is still there. Search it by title or release name, or show one client only. Each import is labelled with where its download is now:

- **Seeding** or **Paused**: the torrent is still in its client.
- **In client**: its client still holds it, such as a finished Usenet download.
- **Finished**: it left its client.
- **Imported**: its client has not answered yet, or is no longer set up in Mydia.

An import stays in the history when **Remove After Import**, **Delete** or **Clear completed** removes its download. **Remove from history** takes a finished one off the list and changes nothing in your library. Removing a title from your library removes its imports from the history too.

Imports whose download was deleted or cleared in an earlier version are not listed, because that deleted their record.

## Stalled Downloads

Mydia watches byte progress on every active download and acts in two stages.

**Stage 1: flagged as stalled.** A download that makes no byte progress for the client's **Stalled Timeout** (default 60 minutes) is flagged with a yellow "Stalled" badge on the Downloads screen. This is a warning, not a verdict. The download keeps its place in the queue, and if bytes start moving again the flag clears itself.

**Stage 2: given up on.** If the download stays stalled for three times the timeout after that (180 minutes on the default, so **4 hours without progress in total**), Mydia gives up on the release. It:

- removes the torrent from your download client
- blocklists that release for **1 day**, so the replacement search does not immediately grab the same dead copy back
- deletes the download from the queue
- queues a fresh search straight away

The blocklist is deliberately short. A torrent with no seeds today may have seeds tomorrow, so a stall earns a cooldown rather than the near-permanent block a corrupt release gets. You will find the give-up recorded in the activity feed and on the media item's history.

While a download is in stage 1, the row tells you exactly when stage 2 will fire and offers two buttons: **Remove and find another** does it immediately, and **Keep waiting** resets the clock and buys another full window.

### Restarts, outages, and paused torrents do not count

Stall time only accrues while Mydia is actually watching a download run. If it goes unobserved for more than 6 minutes, for any reason, the clock resets instead of accruing.

That covers a Mydia restart, a download client that goes unreachable, and a torrent you paused or that sat queued behind others. It is why a torrent can look frozen at the same byte count for a day and never be touched: Mydia only counts the stretches where it watched the download fail to progress, not wall-clock time.

### When Mydia stops giving up

Giving up is capped per media item. After a few automatic rejections for the same movie or episode (3 by default, configurable via `auto_reject_limit`), Mydia stops rejecting and leaves further stalled downloads alone.

The reasoning: if Mydia has already thrown away several releases for one item, the likeliest explanation is that the detection is wrong rather than that every release is bad. Leaving the download alone gives it the chance to finish.

### Debrid clients

Debrid clients default to a 1440-minute (24 hour) timeout instead of 60, because an uncached release legitimately sits waiting on the provider for hours. That makes the give-up deadline **4 days** of no progress. This is intentional: a debrid wait is not a stall.
