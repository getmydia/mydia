# Native release runbook (macOS and Windows)

Runbook for `.github/workflows/release.yml` (spec: https://board.mydia.dev/NEXT/pages/180; plan: https://board.mydia.dev/NEXT/pages/181). Replace `v0.1.0-rc.1` with the version under test. Releases are bare binaries with the SPA embedded plus `SHA256SUMS`: no installers and no archives.

## Preconditions and secrets

- [ ] `gh auth status` is signed in to `github.com` with access to `getmydia/mydia-rs` (release, workflow and attestation commands).
- [ ] Repository Actions secrets are configured (Settings → Secrets and variables → Actions, or `gh secret set`). Never print, log, paste or commit a secret; confirm secret names only:
  ```sh
  gh secret list --repo getmydia/mydia-rs
  ```

- [ ] `APPLE_CERTIFICATE_P12` — base64 of the **Developer ID Application** `.p12`, single line (`base64 -w0 file` on Linux; `base64 -i file | tr -d '\n'` on macOS; `openssl base64 -A -in file` also works).
- [ ] `APPLE_CERTIFICATE_PASSWORD` — export password for the `.p12`.
- [ ] `APPLE_ID` — Apple ID used for notarization.
- [ ] `APPLE_TEAM_ID` — ten-character Apple team ID.
- [ ] `APPLE_APP_PASSWORD` — app-specific password for `notarytool` (not the Apple ID account password).
- [ ] `WINDOWS_CERTIFICATE_PFX` — base64 of the code-signing `.pfx` (optional; on PowerShell: `[Convert]::ToBase64String([IO.File]::ReadAllBytes("cert.pfx"))`).
- [ ] `WINDOWS_CERTIFICATE_PASSWORD` — `.pfx` password (optional; set only together with the PFX).

Apple secrets are required on tags: a missing one fails the `macos` job and nothing is published. On a `workflow_dispatch` dry run, absent Apple secrets skip signing with a notice. Windows stays unsigned when both Windows secrets are unset; a PFX without its password fails tag builds.

## Dry run

A `workflow_dispatch` run builds, signs when secrets are present, smoke-tests and uploads workflow artifacts, but never creates or changes a GitHub Release.

- [ ] Dispatch with the dev version and watch:
  ```sh
  gh workflow run release.yml --ref main -f version=0.0.0-dev
  gh run watch
  ```
- [ ] Confirm `meta`, `web`, `macos-test`, `macos` and `windows` succeeded (`macos-test` is the only macOS run of the test suite, and the binaries upload even when it fails) and `publish` was skipped, and that no release was created:
  ```sh
  gh run view <run-id>
  gh release list --repo getmydia/mydia-rs
  ```
- [ ] Download the workflow artifacts:
  ```sh
  gh run download <run-id>
  ls -l macos-binary/mydia-macos-arm64 windows-binary/mydia-windows-x64.exe
  ```

## Tag a release

- [ ] Ensure the commit is on `main` (the `meta` job requires the tag commit to be an ancestor of `origin/main`) and the tag is strict semver `v<major>.<minor>.<patch>[-prerelease]` (no leading zeros, no `+build` metadata; `relay-v*` is the metadata relay, not the server):
  ```sh
  git fetch origin
  git switch main && git pull --ff-only
  git log -1 --oneline
  ```
- [ ] Tag and push:
  ```sh
  git tag -a v0.1.0-rc.1 -m "mydia v0.1.0-rc.1"
  git push origin v0.1.0-rc.1
  ```
- [ ] Watch the workflow; all jobs including `publish` must succeed:
  ```sh
  gh run list --workflow release.yml --limit 3
  gh run watch <run-id>
  ```

## Verify

Set the version and download the published assets into a clean directory:

```sh
VER=v0.1.0-rc.1
mkdir -p /tmp/mydia-release && cd /tmp/mydia-release
gh release download "$VER" --repo getmydia/mydia-rs
```

- [ ] Checksums:
  ```sh
  sha256sum -c SHA256SUMS    # macOS: shasum -a 256 -c SHA256SUMS
  ```
- [ ] Attestations for both assets:
  ```sh
  gh attestation verify mydia-macos-arm64 --repo getmydia/mydia-rs
  gh attestation verify mydia-windows-x64.exe --repo getmydia/mydia-rs
  ```
- [ ] Release page and prerelease flag (a version containing `-`, such as `0.1.0-rc.1`, is published as a prerelease):
  ```sh
  gh release view "$VER" --repo getmydia/mydia-rs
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

### macOS

Run on a Mac.

- [ ] Signature, hardened runtime and Gatekeeper:
  ```sh
  chmod +x mydia-macos-arm64
  codesign -dv --verbose=4 mydia-macos-arm64                # Authority=Developer ID Application..., flags include runtime
  codesign --verify --strict mydia-macos-arm64
  spctl --assess --type execute -vv mydia-macos-arm64       # accepted, source=Notarized Developer ID
  ```
  `spctl` checks the notary ticket online; without network access it can reject a valid binary (there is no stapled ticket on a bare binary).
- [ ] Version and OpenAPI version:
  ```sh
  ./mydia-macos-arm64 --version                        # mydia 0.1.0-rc.1*<sha7>
  ./mydia-macos-arm64 openapi | jq -r '.info.version'  # 0.1.0-rc.1
  ```
  `<sha7>` is the first seven characters of the tagged commit; OpenAPI `info.version` is the bare version without `*<sha7>`.

### macOS plugin check (hardened runtime)

Wasmtime compiles plugins in-process under the hardened runtime. Exercise one on the signed binary before signing off:

- [ ] Install the repository fixture into a scratch data root and start the server (from a mydia-rs checkout; set `REPO` to its path and `RELEASE_DIR` to the download directory):
  ```sh
  REPO=/path/to/mydia-rs
  RELEASE_DIR=/tmp/mydia-release
  DATA=$(mktemp -d)
  cat > "$DATA/release-check.json" <<'JSON'
  {"slug":"release-check","name":"Release Check","version":"1.0.0","description":"Hardened-runtime plugin check.","author":"Mydia","capabilities":{"events:subscribe":["media_item.added"],"surfaces:page":true},"page":{"title":"Release Check","icon":"hero-film"}}
  JSON
  "$RELEASE_DIR/mydia-macos-arm64" --data-dir "$DATA" plugin install \
    "$REPO/crates/features/plugins/tests/fixtures/page_fixture.wasm" "$DATA/release-check.json" --approve
  GUARDIAN_SECRET_KEY="$(openssl rand -hex 32)" SECRET_KEY_BASE="$(openssl rand -hex 64)" \
    "$RELEASE_DIR/mydia-macos-arm64" --data-dir "$DATA" serve
  ```
- [ ] Finish setup and sign in at `http://localhost:4000/`, open `/plugins/release-check` (the page handler runs in Wasmtime) and check `/admin/plugins` logs: the plugin renders and no runtime/JIT error is logged. Stop the server with Ctrl-C.
- [ ] Only if a plugin fails to start with a memory/JIT error under the hardened runtime, add `com.apple.security.cs.allow-unsigned-executable-memory` to `.github/macos-entitlements.plist` alongside `com.apple.security.cs.allow-jit`, commit it to `main`, and publish a new (higher) version tag. Rerunning an existing tag run reuses its original commit, so it will not pick up the entitlement change; delete and recreate an unannounced tag only if it was never published.

### Windows

Run in an elevated PowerShell on Windows.

- [ ] Signature status (`NotSigned` is expected until the Windows certificate secrets are configured; with a certificate configured expect `Status : Valid`):
  ```powershell
  Get-AuthenticodeSignature .\mydia-windows-x64.exe
  ```
- [ ] Version and OpenAPI version:
  ```powershell
  .\mydia-windows-x64.exe --version
  (.\mydia-windows-x64.exe openapi | ConvertFrom-Json).info.version
  ```
- [ ] Service install and SPA:
  ```powershell
  .\mydia-windows-x64.exe service install   # registers and starts the Windows service
  Start-Process http://localhost:4000/       # SPA loads at /
  ```
  Confirm the SPA loads at `/` and `http://localhost:4000/api/v1/health` reports `0.1.0-rc.1*<sha7>`.
- [ ] Clean up the check install:
  ```powershell
  .\mydia-windows-x64.exe service stop
  .\mydia-windows-x64.exe service uninstall
  ```

## Rerun or repair the same tag

A rerun on the same tag reuses the existing GitHub Release and overwrites its assets; it does not create a duplicate release.

- [ ] Rerun the workflow run for the tag:
  ```sh
  gh run rerun <run-id>            # whole run
  gh run rerun <run-id> --failed   # failed jobs only
  gh run watch <run-id>
  ```
- [ ] Or replace assets by hand after rebuilding (keep `SHA256SUMS` in sync):
  ```sh
  sha256sum mydia-macos-arm64 mydia-windows-x64.exe > SHA256SUMS
  gh release upload v0.1.0-rc.1 mydia-macos-arm64 mydia-windows-x64.exe SHA256SUMS \
    --clobber --repo getmydia/mydia-rs
  ```
  Attestations are created by the workflow: a hand-uploaded asset is not attested, so re-verify and prefer a workflow rerun.
- [ ] Re-verify checksums, attestations, signatures and versions (see "Verify").

## Rollback

- [ ] Delete the GitHub Release and its tag (the remote tag is deleted too):
  ```sh
  gh release delete v0.1.0-rc.1 --cleanup-tag --yes --repo getmydia/mydia-rs
  ```
- [ ] If only the tag must go:
  ```sh
  git tag -d v0.1.0-rc.1
  git push origin :refs/tags/v0.1.0-rc.1
  ```
- [ ] Be careful if clients update-check: installed clients compare semver, so deleting a version or moving a tag does not roll them back and they will not downgrade to an older version. Publish a fixed, higher version instead, and do not re-tag an existing version with different bits. Only remove a tag or release that was never announced and could not have been seen by a client.

## Notes

- **No stapling.** The macOS asset is a bare Mach-O binary; there is no installer and no notarization staple. The notary service records the ticket against the binary, and Gatekeeper fetches it online the first time a quarantined copy launches, so first launch needs network access (`spctl --assess` also needs network access).
- **No installers or archives.** Assets are exactly `mydia-macos-arm64`, `mydia-windows-x64.exe` and `SHA256SUMS`. The SPA is embedded in each binary; `ffmpeg`, `ffprobe` and `fpcalc` still auto-provision at runtime under the data root.
- **Relay tags.** `relay-v*` tags are not server releases; they belong to `relay-release.yml` and the metadata relay image (`docs/relay/cutover.md`).
- **Spec and plan.** Design and implementation plan live on Lific: https://board.mydia.dev/NEXT/pages/180 and https://board.mydia.dev/NEXT/pages/181.

## Current state

`release-server.yml` runs only when started by hand. `v*` tags and the GitHub
Release come from `release.yml`, which does not attach these binaries yet.
