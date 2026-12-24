# Server binaries runbook

How the server binaries of a release are signed and checked by hand. Cutting the
release itself is in [`docs/contributing/releasing.md`](contributing/releasing.md):
`release.yml` builds them with everything else and attaches them to the draft.
Replace `v1.0.0-rc.1` with the version under test.

The assets are bare executables with the SPA embedded, no installers and no
archives: `mydia-server-linux-x64`, `mydia-server-linux-arm64`,
`mydia-server-macos-arm64` and `mydia-server-windows-x64.exe`. `SHA256SUMS`
covers them and the player's files.

## Secrets

Repository Actions secrets. Never print, log, paste or commit one; list names
only, with `gh secret list --repo getmydia/mydia`.

- `MACOS_CERTIFICATE`: base64 of the **Developer ID Application** `.p12`, and
  `MACOS_CERTIFICATE_PASSWORD`, its export password. The macOS player uses the
  same two.
- `APPLE_ID`, `APPLE_TEAM_ID` and `APPLE_APP_PASSWORD` (an app-specific
  password), for `notarytool`.
- `WINDOWS_CERTIFICATE_PFX`: base64 of the code-signing `.pfx` (on PowerShell:
  `[Convert]::ToBase64String([IO.File]::ReadAllBytes("cert.pfx"))`), and
  `WINDOWS_CERTIFICATE_PASSWORD`. Optional: without them the binary is unsigned.

A release needs all the Apple secrets: a missing one fails `server-macos`. A
rehearsal or a dispatched `release-server.yml` builds unsigned instead, with a
notice. A PFX without its password also fails a release.

## Check a branch

`release-server.yml` builds, signs when the secrets are there, smoke-tests and
uploads the macOS and Windows binaries as workflow artifacts. It never touches a
GitHub Release.

```sh
gh workflow run release-server.yml --ref <branch>    # -f platform=macos for one
gh run watch <run-id>
gh run download <run-id> --pattern 'mydia-server-*'
```

The Linux binaries come from the image build, so only
`gh workflow run release.yml --ref <branch> -f dry_run=true` makes them, along
with everything else a release builds.

## Verify

Set the version and download the published assets into a clean directory:

```sh
VER=v1.0.0-rc.1
mkdir -p /tmp/mydia-release && cd /tmp/mydia-release
gh release download "$VER" --repo getmydia/mydia
```

- [ ] Checksums:
  ```sh
  sha256sum --ignore-missing -c SHA256SUMS    # macOS: shasum -a 256 --ignore-missing -c SHA256SUMS
  ```
- [ ] Attestations:
  ```sh
  for f in mydia-server-*; do gh attestation verify "$f" --repo getmydia/mydia; done
  ```
- [ ] Release page and prerelease flag (set on the draft with `--prerelease`):
  ```sh
  gh release view "$VER" --repo getmydia/mydia
  ```

### Server config for manual checks

`mydia serve` refuses to start without `server.guardian_secret_key` (at least 32 characters), and `mydia service install` launches the service with `--config <absolute config/config.yml>` and no shell environment. Before running the binary or installing the service, create a config file in the directory from which you install (or pass an absolute `--config` path):

```sh
mkdir -p config
cat > config/config.yml <<EOF
server:
  guardian_secret_key: "$(openssl rand -hex 32)"
  secret_key_base: "$(openssl rand -hex 64)"
EOF
```

Keep this file; `service install` stores its absolute path. For a foreground `serve` check you can instead pass `GUARDIAN_SECRET_KEY` (at least 32 characters) and `SECRET_KEY_BASE` in the environment.

### Linux

- [ ] Version, on a distribution other than Alpine:
  ```sh
  chmod +x mydia-server-linux-x64
  ./mydia-server-linux-x64 --version    # mydia 1.0.0-rc.1*<sha7>
  ```

### macOS

Run on a Mac.

- [ ] Signature, hardened runtime and Gatekeeper:
  ```sh
  chmod +x mydia-server-macos-arm64
  codesign -dv --verbose=4 mydia-server-macos-arm64                # Authority=Developer ID Application..., flags include runtime
  codesign --verify --strict mydia-server-macos-arm64
  spctl --assess --type execute -vv mydia-server-macos-arm64       # accepted, source=Notarized Developer ID
  ```
  `spctl` checks the notary ticket online; without network access it can reject a valid binary (there is no stapled ticket on a bare binary).
- [ ] Version and OpenAPI version:
  ```sh
  ./mydia-server-macos-arm64 --version                        # mydia 1.0.0-rc.1*<sha7>
  ./mydia-server-macos-arm64 openapi | jq -r '.info.version'  # 1.0.0-rc.1
  ```
  `<sha7>` is the first seven characters of the tagged commit; OpenAPI `info.version` is the bare version without `*<sha7>`.

### macOS plugin check (hardened runtime)

Wasmtime compiles plugins in-process under the hardened runtime. Exercise one on the signed binary before signing off:

- [ ] Install the repository fixture into a scratch data root and start the server (from a checkout of this repository; set `REPO` to its path and `RELEASE_DIR` to the download directory):
  ```sh
  REPO=/path/to/mydia
  RELEASE_DIR=/tmp/mydia-release
  DATA=$(mktemp -d)
  cat > "$DATA/release-check.json" <<'JSON'
  {"slug":"release-check","name":"Release Check","version":"1.0.0","description":"Hardened-runtime plugin check.","author":"Mydia","capabilities":{"events:subscribe":["media_item.added"],"surfaces:page":true},"page":{"title":"Release Check","icon":"hero-film"}}
  JSON
  "$RELEASE_DIR/mydia-server-macos-arm64" --data-dir "$DATA" plugin install \
    "$REPO/crates/features/plugins/tests/fixtures/page_fixture.wasm" "$DATA/release-check.json" --approve
  GUARDIAN_SECRET_KEY="$(openssl rand -hex 32)" SECRET_KEY_BASE="$(openssl rand -hex 64)" \
    "$RELEASE_DIR/mydia-server-macos-arm64" --data-dir "$DATA" serve
  ```
- [ ] Finish setup and sign in at `http://localhost:4000/`, open `/plugins/release-check` (the page handler runs in Wasmtime) and check `/admin/plugins` logs: the plugin renders and no runtime/JIT error is logged. Stop the server with Ctrl-C.
- [ ] Only if a plugin fails to start with a memory/JIT error under the hardened runtime, add `com.apple.security.cs.allow-unsigned-executable-memory` to `.github/macos-entitlements.plist` alongside `com.apple.security.cs.allow-jit`, merge it to `master` and publish a new, higher version.

### Windows

Run in an elevated PowerShell on Windows.

- [ ] Signature status (`NotSigned` is expected until the Windows certificate secrets are configured; with a certificate configured expect `Status : Valid`):
  ```powershell
  Get-AuthenticodeSignature .\mydia-server-windows-x64.exe
  ```
- [ ] Version and OpenAPI version:
  ```powershell
  .\mydia-server-windows-x64.exe --version
  (.\mydia-server-windows-x64.exe openapi | ConvertFrom-Json).info.version
  ```
- [ ] Service install and SPA:
  ```powershell
  .\mydia-server-windows-x64.exe service install   # registers and starts the Windows service
  Start-Process http://localhost:4000/       # SPA loads at /
  ```
  Confirm the SPA loads at `/` and `http://localhost:4000/api/v1/health` reports `1.0.0-rc.1*<sha7>`.
- [ ] Clean up the check install:
  ```powershell
  .\mydia-server-windows-x64.exe service stop
  .\mydia-server-windows-x64.exe service uninstall
  ```

## Repair and rollback

Before publishing, re-run the failed jobs or dispatch `release.yml` again: the
assets on the draft are replaced. A published release is immutable, so its files
cannot be. Publish a fixed, higher version instead: installed servers compare
semver and never downgrade.

## Notes

- **No stapling.** A bare Mach-O binary cannot carry a notarization ticket.
  Gatekeeper fetches it online the first time a quarantined copy launches, so the
  first launch needs network access, as does `spctl --assess`.
- **Not in the binary.** `ffmpeg`, `ffprobe` and `fpcalc` are downloaded at first
  boot into the data root. The web player (`/player`), the built-in torrent
  client's `rqbit` and the built-in VPN come with the Docker image only.
- **Relay tags.** `relay-v*` tags belong to `relay-release.yml` and the metadata
  relay image (`docs/relay/cutover.md`).
- **Spec and plan.** https://board.mydia.dev/NEXT/pages/180 and
  https://board.mydia.dev/NEXT/pages/181.
