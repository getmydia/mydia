# Install without Docker

Every release carries the server as a download for Linux, macOS and Windows.
[Docker](install-docker-compose.md) is still the recommended way to run Mydia.
Use a download when Docker is not an option, or when you want Mydia to run as a
normal program on your desktop machine.

| System | Download |
| --- | --- |
| Linux, x86-64 | [`mydia-server-linux-x64.tar.gz`](https://github.com/getmydia/mydia/releases/latest/download/mydia-server-linux-x64.tar.gz) |
| Linux, arm64 | [`mydia-server-linux-arm64.tar.gz`](https://github.com/getmydia/mydia/releases/latest/download/mydia-server-linux-arm64.tar.gz) |
| macOS, Apple Silicon | [`mydia-server-macos-arm64.tar.gz`](https://github.com/getmydia/mydia/releases/latest/download/mydia-server-macos-arm64.tar.gz) |
| Windows, x86-64 | [`mydia-server-windows-x64.zip`](https://github.com/getmydia/mydia/releases/latest/download/mydia-server-windows-x64.zip) |

These links point at the newest stable release. For a beta, open its page under
[Releases](https://github.com/getmydia/mydia/releases). Mydia 0.21 and earlier,
and `1.0.0-beta.1`, have no server downloads, so the links work once the first
stable release after 0.21 is out.

Each archive holds a single program, with the admin UI and the web player built
in.

## What Docker has that a download does not

- The built-in torrent client and the built-in VPN. Connect
  [a download client](connect-download-client.md) of your own instead.
- `ffmpeg`. Mydia downloads its own copy on first start, or uses the one on your
  `PATH`.

## Linux

The binary has no dependencies and runs on any distribution. Installing it as a
service needs systemd. On an arm64 machine, change the first line to
`ARCH=arm64`:

```bash
ARCH=x64
curl -L "https://github.com/getmydia/mydia/releases/latest/download/mydia-server-linux-$ARCH.tar.gz" | tar -xz
cd "mydia-server-linux-$ARCH"
sudo ./mydia service install
```

Mydia now runs, and starts with the computer. The command copied the program to
`/opt/mydia`, so you can delete the folder you unpacked, and made a `mydia` user
for it. Give that user access to your media folders.

| What | Where |
| --- | --- |
| Database, secret keys and everything else Mydia stores | `/var/lib/mydia` |
| [Environment variables](../reference/environment-variables.md), one `NAME=value` per line | `/etc/mydia/mydia.env` |
| [Configuration file](../reference/configuration.md), if you want one | `/etc/mydia/config.yml` |
| Logs | `journalctl -u mydia` |

Run `sudo systemctl restart mydia` after changing either file. To run Mydia as a
user who can already read your media, use `sudo systemctl edit mydia`:

```ini
[Service]
User=alice
```

### Without root

`./mydia service install` without `sudo` installs a service for your own user. It
runs the program from where it is, so unpack it somewhere it can stay. Mydia then
keeps its data in `~/.local/share/mydia` and reads `~/.config/mydia/mydia.env`.
Use `systemctl --user` and `journalctl --user` with it.

### If you wrote the service yourself

Earlier versions of this page had you write `/etc/systemd/system/mydia.service`.
It keeps working, but Mydia cannot update itself under it. To switch, move the
`Environment=` lines you added to `/etc/mydia/mydia.env`, delete the unit file,
download the new release as above and run `sudo ./mydia service install` in its
folder. The data stays in `/var/lib/mydia`.

## macOS

Unpack the archive somewhere it can stay:

```bash
mkdir -p ~/Applications
curl -L https://github.com/getmydia/mydia/releases/latest/download/mydia-server-macos-arm64.tar.gz \
  | tar -xz -C ~/Applications
cd ~/Applications/mydia-server-macos-arm64
```

Run `./mydia serve` to try it, or install it as a service that starts when you
log in:

```bash
./mydia service install
```

The database and everything else Mydia stores go to
`~/Library/Application Support/mydia`, with the service's logs in `logs` there. The
database file is `mydia_dev.db`.

## Windows

Unpack the archive to `C:\Program Files\Mydia`. The service runs with full system
rights, so keep the program in a folder only administrators can change; a new
folder directly under `C:\` is not one. The program is not signed yet, so Windows
may warn you the first time you run it.

Open PowerShell as an administrator in the unpacked folder and write the two
secrets to a configuration file. The `icacls` line lets only administrators and
the service read it. Without this file Mydia would create the secrets itself, in
`C:\ProgramData\mydia`, where other users of the computer can read them:

```powershell
function New-Secret($bytes) {
  $b = New-Object byte[] $bytes
  [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b)
  [BitConverter]::ToString($b) -replace '-'
}
New-Item -ItemType Directory -Force config | Out-Null
icacls config /inheritance:r /grant:r "*S-1-5-32-544:(OI)(CI)F" "*S-1-5-18:(OI)(CI)F"
@"
server:
  secret_key_base: "$(New-Secret 64)"
  guardian_secret_key: "$(New-Secret 32)"
"@ | Set-Content -Encoding ascii config\config.yml
```

Run `.\mydia.exe serve` to try it, or install it as a Windows service:

```powershell
.\mydia.exe service install
```

The database and everything else Mydia stores go to `C:\ProgramData\mydia`. The
database file is `mydia_dev.db`.

## First visit

Open `http://localhost:4000` as soon as Mydia starts. It asks you to create the
first administrator, as in
[Get Mydia Running](../tutorials/get-mydia-running.md#step-4-create-your-admin-account).
Until you do, anyone on your network who opens Mydia can create that account.

Other settings go in `mydia.env` on Linux, and in `config/config.yml` in the
program's folder on macOS and Windows. See
[Environment variables](../reference/environment-variables.md) and
[Configuration](../reference/configuration.md).

## Check a download

`SHA256SUMS` on the release page lists the checksum of each archive. With the
[GitHub CLI](https://cli.github.com) you can also check that a file was built by
Mydia's release workflow:

```bash
sha256sum --check --ignore-missing SHA256SUMS
gh attestation verify mydia-server-linux-x64.tar.gz --repo getmydia/mydia
```

## Update

[Back up](backup-restore.md) first: an update can change the database so that an
older Mydia no longer opens it.

When a newer release is out, **Admin > System > Status** shows it with an
**Update and Restart** button. Mydia downloads the release, compares it with the published
checksum, checks that it runs on your machine, and restarts as the new version. A
beta offers newer betas and the stable release after them. A stable version only
offers stable ones.

You can do the same from a terminal, in the program's folder:

| System | Command |
| --- | --- |
| Linux | `sudo systemctl start mydia-update` |
| Linux, without root | `./mydia update` |
| macOS | `./mydia update` |
| Windows, as an administrator | `.\mydia.exe update` |

On Linux, `journalctl -u mydia-update` shows what it did. On the others,
`update --check` only says whether there is a newer release.

None of these reads settings saved in the web UI, so a proxy they need has to be
in the environment or the configuration file:

- **Linux system service:** `/etc/mydia/mydia.env` or `/etc/mydia/config.yml`.
  Updates from the web UI need it there too.
- **Everything else:** set the variable in the terminal, or name the file your
  server uses, as in `./mydia --config /path/to/config.yml update`. Updates from
  the web UI use the running server's own settings.

### Automatic updates

Switch on **Install updates automatically** under **Admin > System > Settings >
Updates**, or set `UPDATE_AUTO_INSTALL=true`. Mydia asks whether there is a newer
release shortly after it starts and once a week after that, and installs it at the
next moment nothing is playing. This is off by default.

### Go back

The program an update replaced stays beside the new one, as `mydia.previous`
(`mydia.previous.exe` on Windows). Stop Mydia, rename it back, and start Mydia
again. If the newer version has changed the database, also
[restore your backup](backup-restore.md).

| System | Stop | Start |
| --- | --- | --- |
| Linux | `sudo systemctl stop mydia` | `sudo systemctl start mydia` |
| macOS | `./mydia service stop` | `./mydia service start` |
| Windows | `.\mydia.exe service stop` | `.\mydia.exe service start` |

On macOS and Windows the service remembers where the program is. If you move it,
run `service uninstall` before and `service install` after. `service uninstall`
never deletes your data.
