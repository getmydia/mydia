# Download Clients

Download clients handle the actual downloading of media files. Mydia supports both torrent and usenet clients.

See [Download Clients](../reference/download-clients.md) for the full list of supported client types.

## Adding Download Clients

### Via Admin UI

1. Navigate to **Admin > Configuration > Clients**
2. Click **New**
3. Select client type
4. Enter connection details
5. Test connection
6. Save

### Via Environment Variables

Every download client variable is listed in [Environment variables](../reference/environment-variables.md#download-clients).

See [Download Clients Reference](../reference/download-clients.md#configuration-fields) for the full list of Admin UI configuration fields.

## qBittorrent

qBittorrent is one of the most common torrent clients paired with Mydia. Use these connection values when adding it:

- Type: `qbittorrent`
- Host: your qBittorrent hostname or IP (for example, `qbittorrent` if it runs as a linked container)
- Port: `8080` by default
- Username/Password: your qBittorrent Web UI credentials

## rqbit

Mydia connects to a separately running `rqbit server` over rqbit's HTTP API. Mydia does not install, start, or supervise the rqbit process.

Use these connection values when adding rqbit:

- Type: `rqbit`
- Port: `3030` by default
- Username/password: optional, only when rqbit HTTP basic auth is enabled

rqbit supports torrents only. It does not support categories, labels, tags, or Usenet downloads, so Mydia ignores category settings for rqbit clients. Final organization still happens during import, when Mydia hardlinks or copies completed files into the configured library.

## Debrid

Debrid clients connect to a hosted debrid service instead of a self-hosted daemon, so they need no host or port, only an API key and a provider.

Use these values when adding a debrid client:

- Type: `debrid`
- API Key: your account API key from the provider
- Provider: one of `real_debrid`, `all_debrid`, `premiumize`, `tor_box`. In `config.yml`, `provider` goes under the client's `connection_settings`.

Debrid clients use a 24-hour stall-detection grace period by default (other clients use 60 minutes), because remote caching can take longer to resolve a download before it begins transferring. The provider's API endpoint is built in, so `Host`/`Port` are ignored.

A debrid provider can accept one release and still fail to fetch another: a submission that succeeds only proves your account and the API path work, not that the chosen torrent has seeds. When a provider reports a release as stalled with no seeds, Mydia keeps it active and lets the normal stall detection decide, rather than failing it immediately. TorBox in particular has not been validated against a live subscription, so please [open an issue](https://github.com/getmydia/mydia/issues) if you see behavior that differs from the above.

## Blackhole

A blackhole client writes `.torrent` files into a watched folder for a separate torrent client to pick up, then detects finished downloads in a completed folder. It uses no host or port, only the two folder paths, and it handles torrents only.

A magnet link is written as a `.magnet` text file instead, so the external client must be able to read those too. Mydia recognises a finished download by a folder in the completed folder whose name contains the torrent's info hash. A download saved under any other name is not picked up.

Use these values when adding a blackhole client:

- Type: `blackhole`
- Watch Folder: where Mydia drops `.torrent` and `.magnet` files (`WATCH_FOLDER`)
- Completed Folder: where the external client places finished downloads (`COMPLETED_FOLDER`)

In the environment these are `DOWNLOAD_CLIENT_<N>_WATCH_FOLDER` and `DOWNLOAD_CLIENT_<N>_COMPLETED_FOLDER`. In `config.yml`, put `watch_folder` and `completed_folder` under the client's `connection_settings`.

Both folders must exist, and Mydia must be able to read and write them. Final organization still happens during import, when Mydia hardlinks or copies completed files into the configured library.

## Client Priority

Set the **Priority** field when adding or editing a client on **Admin > Configuration > Clients**; a *lower* number is tried before a higher one, so priority 1 is used before priority 2. The default is 1.

Only clients that support the release's protocol are considered, and Mydia hands the release to a single client. There is no automatic failover: if the selected client rejects the release or is unreachable, the grab fails rather than retrying against the next client. See [How a Title Becomes a File](../explanation/media-pipeline.md#download-client-priority-and-its-one-sharp-edge) for why.

## Categories

Categories help organize downloads:

- Configure a category in your download client
- Set the same category in Mydia, under **Categories** in the client's form. Movies, TV shows and music each have their own field
- Downloads are tagged with the category for their type

rqbit does not have categories or labels. For rqbit clients, leave category fields empty and use the download directory plus Mydia's import step for final organization.

## Download Directory

Where downloads are saved is set in the download client itself. Mydia must be able to read that folder:

- If Mydia sees it at the path the client reports, nothing else is needed
- If Mydia sees it at another path, set **Download Directory** in the client's form in Mydia to that path. For example, when qBittorrent saves to `/downloads` and Mydia sees the same folder as `/media/downloads`, set it to `/media/downloads`. The folder does not need a second volume
- Keep it on the same filesystem as the library for hardlinks

**Download Directory** is the folder the client saves its downloads in by default, as Mydia sees it. It does not change where the client saves files. Mydia asks the client for the name of that folder, and looks for everything the client reports below it in the Download Directory, subfolders for each category included.

Set it even when the paths already match: it is the folder all the client's downloads share, so Mydia never imports it as one download, and can list a download's files when you match them by hand.

Add a mapping under **Admin > Configuration > Path Mappings** instead when:

- The client is rqbit, which does not tell Mydia its default folder
- The client saves some downloads, such as those of one category, outside its default folder

A path mapping always comes before the Download Directory, and so does a reported path that exists in Mydia.

For a debrid client, or a client whose files Mydia fetches from a seedbox, the Download Directory is the folder Mydia saves the fetched files in.

## Remove After Import

With **Remove After Import** on, Mydia deletes a download and its files from the client once it is imported. Your library keeps its copy. The rule is the same for every client:

- A torrent goes when its seeding limit is reached, or right after the import if it has none.
- A tracker's own seeding rules come first: Mydia waits until they are met.
- A torrent that is private, or may be, stays while Mydia does not know its tracker's rules, unless qBittorrent, Transmission or rTorrent has stopped it.
- Usenet downloads go right after the import.

It also applies to downloads that were imported before you turned it on. The exception is torrents without a seeding limit that were imported before you updated to 1.0. They stay, as they did in 0.21:

- In qBittorrent and Transmission, until the client stops them or you delete them.
- In the built-in client, until you set a seeding limit and they reach it, or you delete them. Pausing one does not remove it.

Where the limit comes from depends on the client:

| Client | Seeding limit |
| --- | --- |
| Built-in client | The seed ratio and seed time in its settings |
| qBittorrent, Transmission | The torrent's own limit, else the client's global one. A torrent you force-started (qBittorrent) or set to seed forever (Transmission) stays, and so does one you added again after the import. |
| rTorrent | rTorrent does not tell Mydia whether a limit is set, so a torrent goes only once rTorrent has stopped it. |
| rqbit | None |

qBittorrent before 4.5.1 does not say whether a torrent is private, so without known rules its torrents wait until qBittorrent stops them.

## Testing Connection

Always test connections before saving:

1. Click **Test Connection**
2. Verify successful connection
3. Check for any warnings

## Next Steps

- [Indexers](connect-indexer.md) - Configure release searching
- [Environment Variables](../reference/environment-variables.md) - All configuration options
