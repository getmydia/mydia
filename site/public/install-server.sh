#!/bin/sh
# Installs Mydia Server without Docker, on Linux (systemd) or an Apple Silicon
# Mac, and starts it as a service. Running it again updates the program and
# keeps your data and settings.
#
# Piping a script from the internet into a shell runs code you have not read.
# Docker, or the manual steps on https://mydia.dev/#install, are better ways to
# install Mydia. If you do use this script, download it, read it, then run it:
#
#   curl -fsSLO https://mydia.dev/install-server.sh
#   less install-server.sh
#   sh install-server.sh
#
# What it changes on Linux (it asks for sudo when you are not root):
#   /opt/mydia/mydia                    the program
#   /var/lib/mydia                      the database, secret keys and other data
#   /etc/mydia/mydia.env                your settings, one NAME=value per line
#   /etc/systemd/system/mydia*          the service
#   a system user named mydia           runs the service
# On macOS:
#   ~/Applications/mydia-server-macos-arm64
#   ~/Library/Application Support/mydia
#   ~/Library/LaunchAgents/dev.mydia.server.plist
#
# Everything is in functions and main runs on the last line, so a download that
# stops halfway runs nothing.

set -eu

# MYDIA_DOWNLOAD_URL is for testing the script against other files.
DOWNLOAD_URL="${MYDIA_DOWNLOAD_URL:-https://mydia.dev/download}"
GUIDE_URL='https://docs.mydia.dev/dev/using/how-to/install-binary/'
UNIT=/etc/systemd/system/mydia.service
UNIT_MARKER='# Written by https://mydia.dev/install-server.sh, which replaces this file.'
WORK=''
# Debian leaves the folders with useradd out of a normal user's PATH.
PATH="$PATH:/usr/sbin:/sbin"

say() {
  printf '%s\n' "$*"
}

die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

cleanup() {
  if [ -n "$WORK" ]; then
    rm -rf "$WORK"
  fi
}

need() {
  command -v "$1" >/dev/null 2>&1 || die "this script needs $1"
}

as_root() {
  if [ "$(id -u)" -eq 0 ]; then
    "$@"
  else
    sudo "$@"
  fi
}

detect_platform() {
  os=$(uname -s)
  arch=$(uname -m)
  case "$os/$arch" in
    Linux/x86_64 | Linux/amd64) say linux-x64 ;;
    Linux/aarch64 | Linux/arm64) say linux-arm64 ;;
    Darwin/arm64) say macos-arm64 ;;
    *) die "there is no Mydia Server download for $os on $arch" ;;
  esac
}

# Everything that can be refused is refused before anything is downloaded.
check_linux() {
  [ -d /run/systemd/system ] ||
    die "the service needs systemd, which is not running here. Install by hand: $GUIDE_URL"
  need systemctl
  need useradd
  [ "$(id -u)" -eq 0 ] || need sudo
  if [ -e "$UNIT" ] && ! written_here && ! grep -q 'Written by .mydia service install' "$UNIT"; then
    die "$UNIT exists and was not written by Mydia, so it stays as it is. Update by hand: $GUIDE_URL"
  fi
}

check_macos() {
  [ "$(id -u)" -ne 0 ] || die "run this as yourself, not as root: Mydia starts when you log in"
}

written_here() {
  [ -e "$UNIT" ] && [ "$(head -n 1 "$UNIT")" = "$UNIT_MARKER" ]
}

checksum() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1"
  else
    shasum -a 256 "$1"
  fi | cut -d ' ' -f 1
}

# Downloads the archive, compares it with the release's SHA256SUMS and unpacks it.
download() {
  archive="mydia-server-$1.tar.gz"
  say "Downloading $archive..."
  curl -fsSL -o "$WORK/SHA256SUMS" "$DOWNLOAD_URL/SHA256SUMS" || die "could not download SHA256SUMS"
  curl -fL --progress-bar -o "$WORK/$archive" "$DOWNLOAD_URL/$archive" || die "could not download $archive"

  expected=$(awk -v name="$archive" '$2 == name { print $1 }' "$WORK/SHA256SUMS")
  [ -n "$expected" ] || die "SHA256SUMS does not list $archive. Try again in a few minutes"
  [ "$(checksum "$WORK/$archive")" = "$expected" ] ||
    die "the checksum of $archive does not match. Nothing was installed"
  say 'The checksum matches.'

  tar -xzf "$WORK/$archive" -C "$WORK"
  PROGRAM="$WORK/mydia-server-$1/mydia"
  VERSION=$("$PROGRAM" --version) || die 'the downloaded program does not run on this system'
}

# Puts the new program beside the old one and renames it into place, because a
# running program cannot be written to.
install_linux() {
  say "Installing $VERSION..."
  if "$PROGRAM" update --help >/dev/null 2>&1; then
    # Releases that can update themselves also set up their own service.
    if written_here; then
      as_root rm "$UNIT"
    fi
    as_root "$PROGRAM" service install
    return
  fi

  if ! id mydia >/dev/null 2>&1; then
    as_root useradd --system --user-group --home-dir /var/lib/mydia --shell /usr/sbin/nologin mydia
  fi
  as_root install -d -m 755 -o root -g root /opt/mydia /etc/mydia
  as_root install -m 755 -o root -g root "$PROGRAM" /opt/mydia/mydia.new
  as_root mv -f /opt/mydia/mydia.new /opt/mydia/mydia
  # Only root can read it: it may hold secrets.
  if ! as_root test -e /etc/mydia/mydia.env; then
    as_root install -m 600 -o root -g root /dev/null /etc/mydia/mydia.env
  fi
  service_unit >"$WORK/mydia.service"
  as_root install -m 644 -o root -g root "$WORK/mydia.service" "$UNIT"
  as_root systemctl daemon-reload
  as_root systemctl enable mydia.service
  as_root systemctl restart mydia.service
}

service_unit() {
  cat <<UNIT_FILE
$UNIT_MARKER
# Change settings in /etc/mydia/mydia.env or with \`systemctl edit mydia\`.
[Unit]
Description=Mydia media server
Documentation=https://docs.mydia.dev
Wants=network-online.target
After=network-online.target

[Service]
User=mydia
StateDirectory=mydia
WorkingDirectory=/var/lib/mydia
Environment=MYDIA_DATA_DIR=/var/lib/mydia
Environment=MYDIA_GENERATED_DIR=/var/lib/mydia/generated
Environment=DATABASE_PATH=/var/lib/mydia/mydia.db
EnvironmentFile=-/etc/mydia/mydia.env
ExecStart=/opt/mydia/mydia --config /etc/mydia/config.yml serve
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
UNIT_FILE
}

install_macos() {
  say "Installing $VERSION..."
  folder="$HOME/Applications/mydia-server-macos-arm64"
  mkdir -p "$folder"
  cp "$PROGRAM" "$folder/mydia.new"
  mv -f "$folder/mydia.new" "$folder/mydia"
  # The service reads config/config.yml in the folder it is installed from.
  (cd "$folder" && ./mydia service install)
}

main() {
  need curl
  need tar
  platform=$(detect_platform)
  case "$platform" in
    linux-*) check_linux ;;
    macos-*) check_macos ;;
  esac

  WORK=$(mktemp -d)
  trap cleanup EXIT
  trap 'exit 1' HUP INT TERM
  download "$platform"

  case "$platform" in
    linux-*)
      install_linux
      say ''
      say 'Mydia runs as the user mydia. Give that user access to your media folders.'
      say 'Settings: /etc/mydia/mydia.env    Logs: journalctl -u mydia'
      ;;
    macos-*)
      install_macos
      say ''
      ;;
  esac
  say 'On a new install, open http://localhost:4000 now and create the administrator'
  say 'account. Until you do, anyone on your network can create it.'
}

main "$@"
