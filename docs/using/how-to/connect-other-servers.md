# Connect Plex, Jellyfin or Stash

!!! warning "Experimental"
    Connecting the player to Plex, Jellyfin and Stash servers is new. It may
    change or break between releases. If something goes wrong, please
    [open an issue](https://github.com/getmydia/mydia/issues). Mydia remains
    the server the player is built around, and some features only work there.

Mydia Player can browse and play from Plex, Jellyfin and Stash servers
alongside your Mydia library. Each server you add shows up in the source
switcher, and you can move between them at any time.

## Before you start

- Use the desktop or mobile app. The web player at `/player` cannot add
  these servers.
- You do not need a Mydia server. If the player opens on the Mydia login
  screen, tap **I don't have a Mydia server**.

## Add a server

Open **Add media** in any of these ways:

- **Add media** in the source switcher.
- Settings, **Servers & devices**, then **Add media**.
- **I don't have a Mydia server** on the login screen.

Then pick the kind of server.

!!! note "Plain `http://` is for your own network"
    The examples below use `http://` addresses on a home network. For a
    server anywhere else, enter its `https://` address. Outside your
    network (Tailscale counts as yours), the player refuses a plain
    `http://` Jellyfin address, and a Stash one when you give it an API
    key, so your credentials are never sent in the clear.

### Plex

1. Choose **Plex**. The player shows a code.
2. Go to [plex.tv/link](https://plex.tv/link) on any device and enter the
   code, or tap **Open plex.tv/link** to do it on this one.
3. Under **Choose servers to add**, pick the servers you want and confirm.

Servers other Plex users share with you can be added too.

### Jellyfin

1. Choose **Jellyfin** and enter the **Server address**, for example
   `http://192.168.1.30:8096`.
2. If the server has Quick Connect turned on, the player shows a code.
   Approve it in Jellyfin under Settings, Quick Connect.
3. Otherwise, or if you prefer, tap **Use a password instead** and sign in
   with your **Username** and **Password**.

### Stash

1. Choose **Stash** and enter the **Server address**, for example
   `http://192.168.1.20:9999`.
2. If your Stash requires a login, paste its API key into
   **API key (if Stash asks for a login)**. Stash shows the key, or lets you
   generate one, under Settings, Security.

## Switch Plex Home users

If your Plex account has Home users, open Settings, **Servers & devices**,
open the Plex account and choose **Switch user**. A user protected
by a PIN is asked for it every time; the player never stores it. Each user
sees the servers Plex shares with them.

## Manage or remove servers

Settings, **Servers & devices** lists every server you have added, under
**Media servers**. Open one to see its servers. From there you can add or
remove servers, sign in again, or remove the account. Removing an account only forgets it on this device.
Nothing changes on the server.

## Servers, folders and your other players

**Servers & devices** has three parts, which keep your watch progress in
different places:

| Part | What it is | Where progress is kept |
| --- | --- | --- |
| **Media servers** | Mydia, Plex, Jellyfin and Stash hold the library and stream it | On the server, so it follows you to every device you sign in on |
| **Folders & network shares** | Local folders, SMB, WebDAV and S3 storage that Mydia Player organizes itself (experimental) | On this device, unless you link your other players or they use the same backup |
| **Your other players** | Mydia Player on your other devices | Shared between linked players, for folders and network shares only |

You do not need to link players to keep progress in step on a media server.

### Link another player

1. On one device, open Settings, **Servers & devices** and choose **Show code** under **Link another Mydia Player**.
2. On the other device, open the same screen, choose **Enter code** and type the code or scan the QR code.

Linked players:

- browse and stream each other's folders and network shares, while the device
  that has them is on with Mydia Player open. The videos are not
  copied, only the library's name and file list, and a hidden library is
  never shared.
- share watch progress and match fixes for those files.
- can control what plays on each other.

To stop, choose **Unlink this device**, or **Unlink player** in another
player's menu.

## What works

- Browsing each server's libraries.
- Plex collections, with their own artwork. A Plex library sorted by title
  shows them the way Plex is set to, including hiding the titles inside a
  collection. Other sorts and the Unwatched filter list every title, and so
  does All servers.
- Continue Watching and the server's own home rows.
- Playback, with your position saved back to the server as you watch.
- Watched status: an item is marked watched on the server once you reach
  90%.
- Downloads for offline viewing, in the original quality.
- Casting to Chromecast and DLNA devices. The TV fetches the video from the
  server itself, so it must be able to reach it. Casting to another Mydia
  player does not work for these servers.

## What doesn't work yet

- Mydia's [remote access](remote-access.md). The player connects to these
  servers directly, trying the local address first, then remote ones, then
  Plex's relay for Plex. A server the player cannot reach directly will not
  work away from home.
