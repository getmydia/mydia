# Server downloads: signing and checks

How the server archives of a release are signed, rehearsed and checked. Cutting
the release itself is in [`docs/contributing/releasing.md`](contributing/releasing.md)
(design: https://board.mydia.dev/NEXT/pages/180).

A release carries `mydia-server-linux-x64.tar.gz`, `mydia-server-linux-arm64.tar.gz`,
`mydia-server-macos-arm64.tar.gz`, `mydia-server-windows-x64.zip` and `SHA256SUMS`.
Each archive unpacks to a folder of the same name with the binary and `LICENSE`.
The admin UI and the web player are embedded in the binary. `ffmpeg`, `ffprobe` and
`fpcalc` are provisioned at runtime under the data root.

## Secrets

Repository Actions secrets, which `gh secret list --repo getmydia/mydia` lists by
name. The Apple ones are the player's.

| Secret | Value |
| --- | --- |
| `MACOS_CERTIFICATE` | base64 of the **Developer ID Application** `.p12` |
| `MACOS_CERTIFICATE_PASSWORD` | its export password |
| `APPLE_ID`, `APPLE_TEAM_ID` | the account used for notarization |
| `APPLE_APP_PASSWORD` | app-specific password for `notarytool` |
| `WINDOWS_CERTIFICATE_PFX` | base64 of the code-signing `.pfx` (optional) |
| `WINDOWS_CERTIFICATE_PASSWORD` | its password (only with the PFX) |

A release fails without the Apple ones. A dry run or a dispatch of
`release-server.yml` signs when they are present and builds unsigned otherwise.
Windows stays unsigned while both Windows secrets are unset; a PFX without its
password fails a release.

## Try a branch

`release-server.yml` builds, signs and smoke-tests the macOS and Windows binaries
and runs the test suite on macOS, without touching a release:

```sh
gh workflow run release-server.yml --repo getmydia/mydia --ref <branch> -f platform=macos
```

`release.yml` with `-f dry_run=true` does the same as part of a full rehearsal, and
also packs the archives, as the `mydia-server-archives` artifact.

## Verify a release

```sh
VER=v1.0.0-rc.1
mkdir -p /tmp/mydia-release && cd /tmp/mydia-release
gh release download "$VER" --repo getmydia/mydia -p 'mydia-server-*' -p SHA256SUMS
sha256sum -c SHA256SUMS    # macOS: shasum -a 256 -c SHA256SUMS
for f in mydia-server-*; do gh attestation verify "$f" --repo getmydia/mydia; done
```

### Server config for manual checks

`mydia service install` launches the service with `--config <absolute config/config.yml>` and no shell environment. Without keys, a new install generates them in `secrets.json` in the data root: check that at least once. To check your own keys instead, create a config file in the unpacked folder (or pass an absolute `--config` path):

```sh
mkdir -p config
cat > config/config.yml <<EOF
server:
  guardian_secret_key: "$(openssl rand -hex 32)"
  secret_key_base: "$(openssl rand -hex 64)"
EOF
```

Keep this file; `service install` stores its absolute path. For a foreground `serve` check you can instead pass `SECRET_KEY` and `JWT_SECRET_KEY` in the environment.

### macOS

Run on a Mac, in the unpacked `mydia-server-macos-arm64` folder.

- [ ] Signature, hardened runtime and Gatekeeper:
  ```sh
  codesign -dv --verbose=4 mydia                # Authority=Developer ID Application..., flags include runtime
  codesign --verify --strict mydia
  spctl --assess --type execute -vv mydia       # accepted, source=Notarized Developer ID
  ```
  `spctl` checks the notary ticket online; without network access it can reject a valid binary (there is no stapled ticket on a bare binary).
- [ ] Version and OpenAPI version:
  ```sh
  ./mydia --version                        # mydia 1.0.0-rc.1*<sha7>
  ./mydia openapi | jq -r '.info.version'  # 1.0.0-rc.1
  ```
  `<sha7>` is the first seven characters of the release's commit; OpenAPI `info.version` is the bare version without `*<sha7>`.

### macOS plugin check (hardened runtime)

Wasmtime compiles plugins in-process under the hardened runtime. Exercise one on the signed binary before signing off:

- [ ] Install the repository fixture into a scratch data root and start the server (from a checkout of this repository; set `REPO` to its path and `RELEASE_DIR` to the unpacked folder):
  ```sh
  REPO=/path/to/mydia
  RELEASE_DIR=/tmp/mydia-release/mydia-server-macos-arm64
  DATA=$(mktemp -d)
  cat > "$DATA/release-check.json" <<'JSON'
  {"slug":"release-check","name":"Release Check","version":"1.0.0","description":"Hardened-runtime plugin check.","author":"Mydia","capabilities":{"events:subscribe":["media_item.added"],"surfaces:page":true},"page":{"title":"Release Check","icon":"hero-film"}}
  JSON
  "$RELEASE_DIR/mydia" --data-dir "$DATA" plugin install \
    "$REPO/crates/features/plugins/tests/fixtures/page_fixture.wasm" "$DATA/release-check.json" --approve
  JWT_SECRET_KEY="$(openssl rand -hex 32)" SECRET_KEY="$(openssl rand -hex 64)" \
    "$RELEASE_DIR/mydia" --data-dir "$DATA" serve
  ```
- [ ] Finish setup and sign in at `http://localhost:4000/`, open `/plugins/release-check`. The page shows `{"error":"no route"}`, the fixture's own answer for `/`, which proves that its handler ran in Wasmtime. The plugin's logs under `/admin/plugins` show `on-http ok` and no runtime/JIT error. Stop the server with Ctrl-C.
- [ ] If the server dies instead (`Killed: 9`, and a crash report with `Code Signature Invalid`), the binary lost an entitlement: `codesign -d --entitlements - mydia` must list both of `.github/macos-entitlements.plist`. `scripts/server-smoke.sh` runs a plugin on the signed binary in CI, so it fails there first.

### Windows

Run in an elevated PowerShell on Windows, in the unpacked `mydia-server-windows-x64` folder.

- [ ] Signature status (`NotSigned` is expected until the Windows certificate secrets are configured; with a certificate configured expect `Status : Valid`):
  ```powershell
  Get-AuthenticodeSignature .\mydia.exe
  ```
- [ ] Version and OpenAPI version:
  ```powershell
  .\mydia.exe --version
  (.\mydia.exe openapi | ConvertFrom-Json).info.version
  ```
- [ ] Service install and SPA:
  ```powershell
  .\mydia.exe service install   # registers and starts the Windows service
  Start-Process http://localhost:4000/       # SPA loads at /
  ```
  Confirm the SPA loads at `/` and `http://localhost:4000/api/v1/health` reports `1.0.0-rc.1*<sha7>`.
- [ ] Clean up the check install:
  ```powershell
  .\mydia.exe service stop
  .\mydia.exe service uninstall
  ```

### Updating from the release before

Needs a newer release than the one installed, so check it with the second release that carries this. On each system, install the older release as a service, then:

- [ ] `mydia update --check` names the new version.
- [ ] **Admin > System > Status** offers it, **Update and Restart** installs it, and the page comes back with the new version.
- [ ] `mydia update` from the older release does the same and says that it restarted the service. `mydia.previous` (`mydia.previous.exe` on Windows) is beside the program.

## Repair and rollback

Until the release is published it is a draft: re-run the failed jobs, or dispatch
`release.yml` again with the same version, and the archives are replaced. A
published release is immutable. Ship a fixed, higher version instead of moving a
tag: installed servers compare semver and never downgrade.

## Notes

- **No stapling.** Only app bundles, disk images and installers can carry a
  notarization ticket. Gatekeeper fetches the binary's online the first time a
  quarantined copy starts, so that start needs network access.
- **Relay tags.** `relay-v*` tags are the metadata relay's
  (`docs/relay/cutover.md`), not the server's.
