# Cardigann Indexers

Mydia includes built-in Cardigann indexer support, allowing direct indexer connections without Prowlarr or Jackett.

## Which option to use

Mydia can search trackers three ways. The first two run inside Mydia; the third
is a separate indexer manager Mydia connects to.

| | Built-in engine | Prowlarr-based engine (experimental) | Prowlarr or Jackett server |
|---|---|---|---|
| **Extra services** | None | None, runs inside Mydia | One more container to run |
| **Setup** | On by default | One switch under **Admin > Configuration > Indexers**, then a download of about 26 MB on first use | Run the server, then [add a connection](connect-indexer.md) |
| **Matches Prowlarr's results** | On 19 of 38 public trackers ([checked on 2026-12-23](#verified-trackers)) | On 35 of the same 38; runs Prowlarr's own code | It is Prowlarr |
| **Private trackers** | API key, cookie and form logins, including captcha and 2FA ([details](#private-trackers)); tested against simulated trackers | Prowlarr's own login code; captcha and 2FA as on the built-in engine; tested against simulated trackers | Supported |
| **Trackers on your local network** | Yes | No | Yes |
| **Extra memory** | None | Some, more while searching ([details](#what-to-expect)) | A separate process |
| **Runs on** | Every server Mydia runs on | Linux x86_64 and ARM64, macOS ARM64, Windows x86_64 | Its own container |
| **Maturity** | Default; parsing regression-tested on [21 trackers](#supported-indexers) | Built with an experimental toolchain | Mature |
| **Pick it when** | You want zero setup | You want Prowlarr's results without running Prowlarr | You already run Prowlarr, or a tracker does not work with either built-in option |

The costs of the Prowlarr-based engine are detailed in
[Using the Prowlarr-based engine](#using-the-prowlarr-based-engine-experimental).
For why Mydia ships its own engine at all, see
[Why Mydia ships its own indexer implementation](../explanation/media-pipeline.md#why-mydia-ships-its-own-indexer-implementation).
If you hit a problem with either built-in option, please report it on GitHub.

Cardigann is the community indexer definition format from Jackett, also used by
Prowlarr. Mydia reads those definitions natively, so you can point it at trackers
without running a separate indexer manager.

## Enabling Cardigann

Cardigann is enabled by default:

```bash
ENABLE_CARDIGANN=true
```

To disable:

```bash
ENABLE_CARDIGANN=false
```

This turns library indexers off whichever engine is chosen, and nothing is
downloaded for the Prowlarr-based one. An engine you choose meanwhile is used
once you enable Cardigann again and restart Mydia. The page offers the choice
only if you have library indexers, have chosen the Prowlarr-based engine or have
its file cached.

## Using the Prowlarr-based engine (experimental)

Mydia can run Prowlarr's own Cardigann code inside Mydia, instead of its
built-in engine. It needs no Prowlarr server and is unrelated to adding a
Prowlarr connection. It is recommended for private trackers, since their logins
then follow Prowlarr's code.

Choose the engine under **Admin > Configuration > Indexers**, in the **Library
Indexers** section: **How library indexers run** shows the active engine, and
**Change** opens a **Built-in** and a **Prowlarr-based** card. The default is
Built-in. Switching takes effect without a restart, and you stay logged in to
your trackers whichever way you switch.

The active engine runs the searches and health checks of your library indexers,
and gets the `.torrent` or magnet link when you grab one of their releases.

### Switching to it

The first time you choose Prowlarr-based, Mydia downloads the engine from
GitHub: about 26 MB, which take 107 to 126 MB on disk depending on your
platform. It arrives ready to run, so your server does not have to compile
anything. The page shows the progress. The built-in engine keeps serving your
searches meanwhile, and searches move over by themselves when the new engine is
ready.

The file is kept in a `cardigann` folder in your data directory
(`MYDIA_DATA_DIR`, which is `/config` in the Docker image), so later starts
download nothing. Keep that directory on a volume, or every new container
downloads the engine again. A Mydia update can need a newer engine. Mydia then
downloads that one and removes the old file.

The engine is available for Linux on x86_64 and ARM64, macOS on ARM64 and
Windows on x86_64. On anything else the page says that there is none for your
platform.

### If the download fails

The page shows the reason, and the built-in engine keeps serving your searches.

- Problems that can pass, such as a network failure, are retried by themselves:
  after 30 seconds at first, then less and less often, up to every 30 minutes.
  **Retry now** tries again at once.
- A file that does not match your Mydia version, a platform without an engine
  and a processor the engine does not run on are not retried by themselves. Use
  **Retry now** once you have fixed the cause, or choose Built-in.

### Switching back

Choosing Built-in applies at once and frees the engine's memory. The downloaded
file stays, so switching to Prowlarr-based again needs no download. To delete
it, open **Change** and use **Remove cached Prowlarr-based engine**. The button
appears while Built-in is active and there is a file to delete.

### Pinning the choice

To fix the engine outside the page, for example in a Docker Compose file, set:

```bash
CARDIGANN_ENGINE=prowlarr
```

The variable wins over the page and locks the choice there. Use `builtin` or
`prowlarr`, in lower case. Anything else runs the built-in engine.

### What to expect

- **Your credentials stay on the tracker's own sites.** The engine sends your
  session, keys and login forms only to the addresses that the tracker's
  definition names, whatever a page links or redirects to. The one exception is
  a form that meets a Cloudflare challenge: your own FlareSolverr gets it, see
  [What FlareSolverr gets to see](#what-flaresolverr-gets-to-see). The built-in
  engine does not log in anywhere else either, so for a tracker that needs its
  login on another domain, use a Prowlarr or Jackett server. When a release's
  download link leads to another site, the built-in code fetches it, without your
  session.
- **It cannot reach trackers on your local network.** The engine refuses private
  addresses. Use the built-in engine for those trackers.
- **No logins over plain `http://`.** Anyone on the way could read them, so the
  engine sends no session, login or form to an `http://` address, and no key in
  a header. A key that is part of a search or download address is still sent.
  The built-in engine refuses these logins too. A tracker that redirects to
  `https://` works.
  For one that does not, a search ends with "Refused to send a login or form to
  ..., which is not reached over https". Trackers that need neither a login nor
  a form are searched over `http://` as usual. The way to your own FlareSolverr
  is [up to you](#what-flaresolverr-gets-to-see).
- **It can show fewer results.** Prowlarr's code leaves out releases in a
  category that the tracker's definition does not map. The built-in engine shows
  them.
- **Memory.** Expect Mydia to use about 20 to 55 MB more while the engine is
  idle, about 115 MB more during a search and about 180 MB more while two run at
  once. Mydia itself took about 130 to 160 MB. These figures are the server's
  resident memory, measured with the Docker image on Linux x86_64. Other
  platforms can differ. If your data directory is mounted `noexec`, or other
  accounts can write to the engine's file or its directory, the engine takes
  about 75 MB more for as long as it is loaded.
- **Speed.** One search takes about as long as with the built-in engine. The
  engine adds less than 0.1 seconds on a usual results page, and most of the time
  goes to waiting for the tracker.
- **Two at a time.** Two searches run at a time and the others wait their turn,
  so a search over many indexers takes longer to finish. The indexers at the
  back of the queue can time out before Mydia asks them. A grab does not wait
  for searches, and takes about as much extra memory as one while it runs.
- **Dead links.** When a tracker's address is down or blocked, a search moves on
  to the next one its definition lists, three at most, and remembers the one
  that worked.
- **FlareSolverr** works as with the built-in engine, except that it can also
  get a login form. See [What FlareSolverr gets to see](#what-flaresolverr-gets-to-see).
- **It is experimental.** Its logins are tested against simulated trackers only,
  see [Private trackers](#private-trackers). Please report what does not work.

### Without internet access on the server

Mydia can use a file that you put in place yourself. It must be the engine that
your Mydia version needs, for the platform your server runs on.

1. Choose the Prowlarr-based engine. The download fails, and the line with
   `Cardigann engine: downloading` in Mydia's log names the file it needs:
   `cardigann-<build>-<platform>.cwasm`. The line is written at the `info` level,
   so it is missing while `LOG_LEVEL` is `warning` or `error`.
   `<platform>` is the end of the name, such as `linux-x86_64`, and `<build>` is
   everything between it and `cardigann-`.
2. On a computer with internet access, open
   `https://github.com/getmydia/mydia/releases/tag/cardigann-cwasm-<build>`, with
   the build from the log line. Under **Assets**, download the file with the name
   from the log and `.gz` at the end.
3. Unpack it, for example with `gunzip`, and copy the `.cwasm` file to your
   server, where Mydia can read it. With Docker, put it on the volume mounted at
   `/config`.
4. Set its path, as Mydia sees it, and restart Mydia. With Docker, that is a path
   such as `/config/cardigann-<build>-<platform>.cwasm`. Add the variable to the
   container's settings and create the container again, for example with
   `docker compose up -d`: `docker restart` does not pick up a new variable.

```bash
CARDIGANN_ENGINE_PATH=/path/to/cardigann-<build>-<platform>.cwasm
```

Mydia checks the file against the checksum built into your version and refuses
any other file. It downloads nothing and never changes or deletes your file. Let
only the account Mydia runs as, or root, write to the file and to the directory
it is in. On Linux and macOS, Mydia otherwise copies the engine into memory
before it checks it, so that nobody can change it afterwards, and that takes
about 75 MB more. On Windows it does not look at who can write there, and whoever
can replace the file while Mydia runs can have their own code run with Mydia's
rights. The variable does not choose the engine, so keep it chosen on the page or
with `CARDIGANN_ENGINE`.

After a Mydia update the page can say that the file is not the one this version
needs. The built-in engine serves your searches until you replace it. To see the
new name in the log, start Mydia once without the variable.

The variable `CARDIGANN_WASM_PATH` of earlier versions named a different kind of
file. Mydia ignores it and logs a warning.

## Supported Indexers

Mydia syncs the full upstream definition catalogue. Coverage is strongest for
public trackers.

### Verified trackers

On the Indexers page, **Verified** means that searches on that tracker gave the
same results as a real Prowlarr with the engine you use. **Verified on
Prowlarr-based** or **Verified on Built-in** means that only the other engine
did, and the engine cards under **Change** name the trackers that only they are
verified on. Point at the badge to see when it was checked.

The badges come from a comparison we run now and then, and each Mydia version
carries the results of the latest one. On 2026-12-23 it covered 78 public
trackers, with two searches on each. Prowlarr found something on 38 of them:

| | Same results as Prowlarr |
|---|---|
| Prowlarr-based engine | 35 of 38 |
| Built-in engine | 19 of 38 |

"The same" allows for 5% of the releases to differ, since a tracker's list can
change between two searches. On eight of its other 19 trackers, the built-in engine
does not recognise the category of most releases. Automatic searches skip those
releases.

No badge does not mean that a tracker is broken. It was not compared (private
trackers need an account), Prowlarr could not reach it either, or the results
were not the same.

### Regression tests

These indexers have captured search responses in the test suite, so their
parsing is checked on every build.

- ACG.RIP
- BlueRoms
- Byrutor
- CrackingPatching
- EBookBay
- EZTV
- Internet Archive
- LimeTorrents
- MagnetDownload
- MegaPeer
- nekoBT
- RuTor
- showRSS
- The Pirate Bay
- Torrent Downloads
- TorrentGalaxyClone
- TorrentKitty
- Torrent.LT
- TorrentProject2
- World-torrent
- YTS

**Everything else:**

The remaining definitions are included and may well work, but nothing pins their
behaviour, so an upstream site change can break them silently. For private
trackers, see [Private trackers](#private-trackers).

## Private trackers

A private tracker needs an account, and Mydia logs in to it for you. Which
settings an indexer asks for comes from its definition, so the form under
**Admin > Configuration > Indexers** shows exactly the fields that tracker
needs. Most use one of three kinds of login.

### API key

Trackers with an API (many UNIT3D sites, whose definitions end in `-api`) ask
for an **API key**. Generate one in your account settings on the tracker's
website, usually under a "Security" or "API key" tab, and paste it in. Mydia
sends it with every search. There is no session to expire; if the key is
revoked, searches fail with an authentication error until you paste a new one.
The Prowlarr-based engine cannot tell a refused key from an empty search on
trackers whose definition logs in at the address it also searches, such as most
with a NexusPHP or Torznab API. There, a wrong or revoked key can look like a
search without results. UNIT3D definitions log in at another address, so the
error is shown.

### Username and password

Most other trackers ask for a **username** and **password**. Mydia fetches the
tracker's login page, fills in the form (including the hidden security token
many sites put on it), submits it and keeps the session cookie the tracker
hands back. That session is reused for every search and grab until the
tracker stops accepting it. Then Mydia logs in again once, by itself, and
repeats the search. Changing the indexer's settings drops the stored session,
so new credentials get a fresh login.

### Cookie

Some trackers block automated logins altogether, and their definitions ask for
a **cookie** instead. Log in to the tracker in your browser, open the
developer tools, copy the `Cookie` header of any request to the site, and
paste the whole value into the indexer's cookie setting. When the tracker ends
that browser session, searches fail until you paste a fresh cookie.

### Captcha and two-factor codes

Some login forms show a captcha image or ask for a one-time two-factor (2FA)
code. Mydia cannot answer those, so it asks you:

1. The first search that needs a login stops, and the indexer shows
   **Needs login** on the Indexers page. Searches skip it from then on rather
   than fail over and over.
2. Click the key icon (**Log in**) on that indexer. Mydia opens the tracker's
   login page and shows its captcha image and a field for the 2FA code, if the
   tracker asks for one. If the image is unreadable, **New image** fetches
   another.
3. Type the answers and press **Log in**. The indexer goes back to healthy and
   searches resume on the session the tracker returned.

The answers are used once and never stored. When the tracker ends the session
later, the indexer shows **Needs login** again and you repeat these steps. If you
leave the 2FA field empty, Mydia submits it empty, which is what trackers expect when 2FA is not turned on for your account.

This works the same with the built-in and the Prowlarr-based engine: the
**Log in** button always runs the built-in login, and both engines use the
session it stores.

### Grabs and your passkey

A grab downloads the `.torrent` from the tracker with your session or key, and
Mydia hands that file to your download client unchanged, so the tracker's own
announce URL and your passkey stay in it. Grab log lines name the tracker's
host, never the download link or the file's contents, so the passkey they carry
stays out of the logs at the default log level. With `LOG_LEVEL=debug`, the
database query log prints stored download links, passkey included, so keep debug
logs private and do not paste them into public reports.

### What is covered

Of the 440 private-tracker definitions in the upstream catalogue (counted on
2026-10-30), all 440 log in with features the built-in engine implements:

| Login | Definitions |
| --- | --- |
| API or URL (`get`) | 142 |
| Pasted cookie (`cookie`) | 134 |
| Login form (`form`) | 97 |
| Posted credentials (`post`) | 65 |
| No login | 2 |
| Stops for an image captcha | 41 |
| Stops for a 2FA code | 21 |

"Implements" means the definition's login features are supported, not that a
login to that tracker has been seen working. Mydia's tests run full journeys
(log in, search, session expiry, captcha, grab) against simulated trackers built
like the common tracker software (UNIT3D, Gazelle and captcha login forms), but
nobody on the project has accounts on most real ones.

**Please report what you find.** If a private tracker works, or fails, open an
issue or a discussion on GitHub with the tracker's name, which engine you use,
and the error the Indexers page shows. Leave out your passkey, API key and
cookies. Reports from real accounts are how private-tracker support gets
verified.

### Dead and moved domains

Public trackers rotate domains often. When one stops
answering, a search moves on to the next link its definition lists and remembers
the one that worked, so later searches start there. A search tries three links at
most. The built-in engine also tries the historical links a definition keeps,
after the current ones. The Prowlarr-based engine uses the current ones only. No
configuration is involved.

## Configuration

### Adding a Cardigann Indexer

1. Navigate to **Admin > Configuration > Indexers**
2. Click **Add Indexer**, then **Browse Indexer Library**
3. Find the indexer and switch it on. If the list is empty, press **Sync Library** first
4. If it needs credentials, press **Configure** next to it, fill in the fields, then use **Test Connection** and **Save**

### Indexer Settings

Each indexer may have specific settings:

- Username/Password
- API Key
- Cookie authentication
- Site-specific options

Refer to the indexer's requirements in the Admin UI.

## FlareSolverr Integration

Some indexer sites are protected by Cloudflare or similar anti-bot services. You can use [FlareSolverr](https://github.com/FlareSolverr/FlareSolverr) to bypass these challenges automatically.

### Setup

1. Run a FlareSolverr instance (e.g., via Docker)
2. Configure the following environment variables:

```bash
FLARESOLVERR_URL=http://flaresolverr:8191
# FLARESOLVERR_ENABLED is auto-enabled when URL is set
# FLARESOLVERR_TIMEOUT=60000
# FLARESOLVERR_MAX_TIMEOUT=120000
# FLARESOLVERR_MAX_CONCURRENT_REQUESTS=1
```

See [Environment Variables](../reference/environment-variables.md#flaresolverr) for the full reference.

### What FlareSolverr gets to see

When a site answers with a challenge and FlareSolverr is on for that indexer,
Mydia passes the request on to the FlareSolverr you configured. That is the
address, which can contain a key, and the fields of a form. With the
Prowlarr-based engine it can be the login form with your username and password,
but never your session cookies. The built-in engine sends logins to the tracker
only. So use a FlareSolverr that you run yourself.

A form travels to FlareSolverr the way its address says. With an `http://`
address it is not encrypted, so keep FlareSolverr on a private network then, such
as the Docker network it shares with Mydia.

FlareSolverr opens the page in a browser of its own, which follows redirects
without asking Mydia. The Prowlarr-based engine drops a page that ended on a
private address, but by then the browser has already asked for it. If that
matters to you, run FlareSolverr on a network that does not reach your other
services.

## Limitations

### Known Issues

- Some indexers may not parse results correctly
- Authentication may fail on some sites
- Rate limiting varies by indexer
- Captcha and 2FA logins need you to log in from the Indexers page whenever the
  tracker ends the session (see [Captcha and two-factor codes](#captcha-and-two-factor-codes))

## Troubleshooting

### Search Returns No Results

1. Test the indexer connection
2. Check if the site is accessible
3. Verify credentials if required
4. Check application logs for errors

### Connection Failed Behind a Proxy

If your container reaches the internet only through an HTTP proxy, set `MYDIA_PROXY_URL` (or `HTTPS_PROXY`) and Mydia sends both Cardigann engines through it. Without it, searches fail with connection errors. With a proxy other than the built-in VPN, the Prowlarr-based engine still looks up tracker names on this server before it uses the proxy, so the server needs a DNS that knows them. See [Outbound proxy](../reference/configuration.md#outbound-proxy).

### Authentication Errors

1. Verify credentials are correct
2. For a cookie login, paste a fresh cookie from your browser
3. An indexer showing **Needs login** wants a captcha or 2FA code: use its
   **Log in** button

### Rate Limiting

1. Reduce search frequency
2. Add delay between requests
3. Consider using fewer indexers

## Reporting Issues

When reporting Cardigann issues:

1. Include the indexer name
2. Describe the expected vs. actual behavior
3. Include relevant log entries
4. Specify if it works with Prowlarr/Jackett

## Blocked Indexers

If your internet provider blocks an indexer site, you can reach it through a VPN while your torrents keep their direct connection:

1. In **Admin > System > Settings**, edit the **Built-in VPN** row, turn on **Use the VPN**, enter your provider and credentials, and save. It does not need the built-in torrent client.
2. Edit the **Outbound proxy** row and set **Send requests through** to **Built-in VPN**, which is offered once the VPN is saved. Leave **Indexers** on; turn off **Metadata** and **Other** if you only want indexer traffic tunneled. Save.
3. If torrents should not use the VPN, turn off **Route torrent traffic through the VPN** in the built-in client's settings under **Admin > Configuration > Clients** (`MYDIA_TORRENT_THROUGH_VPN=false`).
4. Wait for the VPN to show as running, and search again.

If the VPN drops, indexer searches fail with the reason instead of going out directly. A LAN indexer with a dotted name needs an entry in the proxy bypass list.

An indexer searched through FlareSolverr is fetched by FlareSolverr itself, not by Mydia, so the VPN does not carry that request. Route FlareSolverr's own traffic (for example, run it behind a VPN of its own) if its sites are blocked too. See [Send indexer traffic through the VPN](../reference/configuration.md#send-indexer-traffic-through-the-vpn).

## Next Steps

- [Indexers](connect-indexer.md) - Prowlarr, Jackett, and Newznab setup
- [How a Title Becomes a File](../explanation/media-pipeline.md#why-mydia-ships-its-own-indexer-implementation) - Why Mydia has a native Cardigann engine at all, and what it trades away
