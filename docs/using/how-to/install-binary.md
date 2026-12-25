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

The binary has no dependencies and runs on any distribution. Unpack it and create
a user for it. On an arm64 machine, change the first line to
`ARCH=arm64`:

```bash
ARCH=x64
curl -LO "https://github.com/getmydia/mydia/releases/latest/download/mydia-server-linux-$ARCH.tar.gz"
sudo tar -xzf "mydia-server-linux-$ARCH.tar.gz" -C /opt
sudo mv "/opt/mydia-server-linux-$ARCH" /opt/mydia
sudo useradd --system --home-dir /var/lib/mydia --shell /usr/sbin/nologin mydia
```

Generate the two secrets Mydia needs. Keep this file: new secrets sign everyone
out.

```bash
sudo tee /etc/mydia.env >/dev/null <<EOF
SECRET_KEY_BASE=$(openssl rand -hex 64)
GUARDIAN_SECRET_KEY=$(openssl rand -hex 32)
EOF
sudo chmod 600 /etc/mydia.env
```

Then create `/etc/systemd/system/mydia.service`:

```ini
[Unit]
Description=Mydia
Wants=network-online.target
After=network-online.target

[Service]
User=mydia
StateDirectory=mydia
WorkingDirectory=/var/lib/mydia
Environment=MYDIA_DATA_DIR=/var/lib/mydia
Environment=MYDIA_GENERATED_DIR=/var/lib/mydia/generated
Environment=DATABASE_PATH=/var/lib/mydia/mydia.db
EnvironmentFile=/etc/mydia.env
ExecStart=/opt/mydia/mydia serve
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

Start it, and give the `mydia` user access to your media folders:

```bash
sudo systemctl enable --now mydia
```

## macOS

Unpack the archive somewhere it can stay, and write the two secrets to a
configuration file beside it:

```bash
mkdir -p ~/Applications
curl -L https://github.com/getmydia/mydia/releases/latest/download/mydia-server-macos-arm64.tar.gz \
  | tar -xz -C ~/Applications
cd ~/Applications/mydia-server-macos-arm64
mkdir -p config
cat > config/config.yml <<EOF
server:
  secret_key_base: "$(openssl rand -hex 64)"
  guardian_secret_key: "$(openssl rand -hex 32)"
EOF
chmod 600 config/config.yml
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
the service read it:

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

Other settings go in the same places as the secrets: environment variables on
Linux, `config/config.yml` on macOS and Windows. See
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

[Back up](backup-restore.md) first. Stop Mydia, replace the program with the one
from the new archive, and start it again. Leave the configuration file where it is.

| System | Stop | Start |
| --- | --- | --- |
| Linux | `sudo systemctl stop mydia` | `sudo systemctl start mydia` |
| macOS | `./mydia service stop` | `./mydia service start` |
| Windows | `.\mydia.exe service stop` | `.\mydia.exe service start` |

On macOS and Windows the service remembers where the program is. If you move it,
run `service uninstall` before and `service install` after.
