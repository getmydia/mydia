# Install without Docker

Releases carry the server as a single executable for Linux, macOS and Windows,
with the web interface built in. The [Docker image](install-docker-compose.md)
is still the recommended install, because some features come only with it:

| Feature | Docker image | Server binary |
| --- | --- | --- |
| Library, indexers, downloads, web interface | Yes | Yes |
| `ffmpeg`, `ffprobe` and `fpcalc` | Included | Downloaded on first start |
| Web player at `/player` | Yes | No, use a [player app](https://mydia.dev/download) |
| Built-in torrent client | Yes | Only with `rqbit` on your `PATH`; otherwise [connect a client](connect-download-client.md) |
| Built-in VPN | Yes | No |

## Download

Get the file for your system from the
[releases page](https://github.com/getmydia/mydia/releases). Releases up to
1.0.0-beta.1 do not have them.

| System | File |
| --- | --- |
| Linux, x86-64 | `mydia-server-linux-x64` |
| Linux, ARM64 | `mydia-server-linux-arm64` |
| macOS, Apple Silicon | `mydia-server-macos-arm64` |
| Windows, x86-64 | `mydia-server-windows-x64.exe` |

The Linux files need no particular distribution or system library. The macOS file
is notarized by Apple and needs network access the first time it starts. The
Windows file is not code-signed, so SmartScreen may ask on first start: click
**More info**, then **Run anyway**.

To check a download, get `SHA256SUMS` from the same release and run this in the
folder that holds both files:

```bash
sha256sum --ignore-missing -c SHA256SUMS          # Linux
shasum -a 256 --ignore-missing -c SHA256SUMS      # macOS
```

## Linux

Install the binary and create a user, a data directory and the two secrets:

```bash
sudo install -m 755 mydia-server-linux-x64 /usr/local/bin/mydia
sudo useradd --system --home-dir /var/lib/mydia --create-home mydia
sudo mkdir -p /etc/mydia
sudo tee /etc/mydia/env >/dev/null <<EOF
SECRET_KEY_BASE=$(openssl rand -hex 32)
GUARDIAN_SECRET_KEY=$(openssl rand -hex 32)
MYDIA_DATA_DIR=/var/lib/mydia
MYDIA_GENERATED_DIR=/var/lib/mydia/generated
DATABASE_PATH=/var/lib/mydia/mydia.db
EOF
sudo chmod 600 /etc/mydia/env
```

Create `/etc/systemd/system/mydia.service`:

```ini
[Unit]
Description=Mydia
After=network-online.target
Wants=network-online.target

[Service]
User=mydia
EnvironmentFile=/etc/mydia/env
WorkingDirectory=/var/lib/mydia
ExecStart=/usr/local/bin/mydia serve
Restart=on-failure

[Install]
WantedBy=multi-user.target
```

Start it, then open `http://localhost:4000`:

```bash
sudo systemctl enable --now mydia
```

The `mydia` user needs read and write access to your media folders.

## macOS

```bash
chmod +x mydia-server-macos-arm64
export SECRET_KEY_BASE=$(openssl rand -hex 32)
export GUARDIAN_SECRET_KEY=$(openssl rand -hex 32)
export MYDIA_GENERATED_DIR="$HOME/Library/Application Support/mydia/generated"
./mydia-server-macos-arm64 serve
```

Keep the two secrets and reuse them on every start: new ones sign everybody out.
The database and the rest of Mydia's data are in
`~/Library/Application Support/mydia`.

## Windows

In PowerShell:

```powershell
$env:SECRET_KEY_BASE = "<at least 64 random characters>"
$env:GUARDIAN_SECRET_KEY = "<at least 32 random characters>"
$env:MYDIA_GENERATED_DIR = "$env:ProgramData\mydia\generated"
.\mydia-server-windows-x64.exe serve
```

Keep the two secrets and reuse them on every start. The database and the rest of
Mydia's data are in `%ProgramData%\mydia`.

## Update

Stop Mydia, replace the file with the one from the new release and start it
again. Migrations run on startup, after a snapshot of a SQLite database. See
[Backing Up and Restoring](backup-restore.md).

All settings are in the
[environment variable reference](../reference/environment-variables.md).
