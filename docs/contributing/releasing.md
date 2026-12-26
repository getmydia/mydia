# Releasing

Mydia and the metadata-relay service release through two different mechanisms.
This page covers both.

## Mydia

Releases are draft-first. The draft is created by hand, the workflow builds
against it, and the workflow publishes it at the end. GitHub creates the git tag
at publish time, so no tag exists while the release is being built.

This shape is forced by two constraints. The repository has Immutable Releases
enabled, so assets can only be uploaded while a release is still a draft. And
GitHub Actions silently drops the `release: created` event for drafts, so the
workflow cannot trigger on the release itself and is dispatched manually
instead.

### Cutting a release

**1. Write the release notes into the repository.**

Open a PR adding `crates/features/system/priv/changelog/0.13.0.md`, containing only what changed in
this release. Do not carry forward the previous version's content; the app
stacks releases itself for anyone who skipped one.

This must be the last thing merged before you pin a commit, because the draft
targets a SHA and the image is built from it. The workflow refuses to build a
stable release whose notes file is missing at the pinned commit, failing in
`prepare` before any platform build starts.

Prereleases are exempt. They keep hand-written notes and ship no bundled file.

**2. Pin a commit and create the draft.**

```bash
git fetch origin
SHA=$(git rev-parse origin/master)

gh release create v0.13.0 \
  --repo getmydia/mydia \
  --target "$SHA" \
  --draft \
  --notes-file crates/features/system/priv/changelog/0.13.0.md
```

Add `--prerelease` for a beta or rc.

`--target` must be a full commit SHA. A branch name is resolved once when the
workflow builds and again when GitHub creates the tag, which lets the tag land
on code that was never built. The workflow rejects a draft that targets a
branch.

Pinning also fixes what the release contains. Anything merged to master after
this point is simply not in the release, which is what you want, and the
workflow tells you about it rather than absorbing it silently.

**3. Dispatch the workflow.**

```bash
gh workflow run release.yml --repo getmydia/mydia -f version=v0.13.0
```

The workflow builds the Docker image for both architectures, builds and signs the player for Android, iOS, macOS, Windows and
Linux, packs the server for Linux, macOS and Windows, uploads the assets to the
draft, and publishes it.

Nothing reaches users before that. Only then does the workflow move the floating
Docker tags (`latest` or `beta`, see "Docker tags") and hand the iOS build to the
external TestFlight groups. If one of those jobs (`Docker / Floating tags`,
`Player / iOS / Distribute`) fails, the release is already out: re-run the failed
job.

The Windows player bundles a GPLv3 `libmpv-2.dll`, so the workflow also adds a
link to its source to the release notes, and refuses to publish when that
archive is missing. After a libmpv bump whose source was not uploaded, follow
the error, then re-run the failed jobs. A draft pinned to a commit without
`player/tool/bundle_windows_licenses.ps1` also stops there, with no source URL;
re-running keeps the same commit, so re-pin the draft to a newer one and
dispatch again. See "The Windows libmpv is a current shinchiro build" in
`player/docs/packaging.md`.

For a stable release it then deploys versioned documentation and the hosted web
player (`web.mydia.dev`). Prereleases skip both.

### When 1.0 becomes `:latest`

The Compose file in the README and on mydia.dev (`site/src/data/compose.ts`, with
its test and `Install.astro`) runs `:latest`. While that is 0.21 it has to use the
deprecated `SECRET_KEY_BASE`, `GUARDIAN_SECRET_KEY` and `PHX_HOST`, because 0.21
reads nothing else for the secrets. Once 1.0 is published and the documentation's
`latest` shows it:

- In both Compose files, delete the two secret keys, which 1.0 generates itself, and
  change `PHX_HOST` to `URL_HOST`.
- In the README, drop the step that generates the keys, the words that tell the reader to
  replace the placeholders, and the note about the new names. Update the notice at the
  top, which calls 0.21 the latest release.
- On the website, delete the key generator: in `Install.astro` the "Generate secret keys"
  step, the words about pasting the keys in the step after it, the toggle, and the part of
  the script that handles `#install` (keep the part for `[data-install-code]`, the Copy
  button); in `site/src/data/`, `composeWithSecrets` and `randomSecret` with their tests.
- Find the pages that still say `:latest` is 0.21 (`rg '0\.21' docs/using`), such as
  `update-mydia.md`, `upgrade-to-rust.md`, and the note "These steps need Mydia 1.0" in
  the tutorial and the four platform guides, which should be deleted.
- Set `SHOW_INSTALL_PICKER` to `true` in `site/src/data/platforms.ts`, so that the
  website offers the Portainer, TrueNAS, Unraid and Synology guides. Check the four
  links first.
- Link the same four guides in the README, above its Compose block.
- Delete this section.

### The server downloads

| Asset | Built by |
| --- | --- |
| `mydia-server-linux-x64.tar.gz`, `mydia-server-linux-arm64.tar.gz` | the image build: the same static binary |
| `mydia-server-macos-arm64.tar.gz` | `release-server.yml`, signed and notarized |
| `mydia-server-windows-x64.zip` | `release-server.yml`, unsigned until a certificate is configured |
| `SHA256SUMS` | the `server-archives` job, which also attests every archive |

Each archive holds one binary with the admin UI and the web player embedded.
The web player is built once per release, by Nix (`Server / Web player`), and the
images and every binary take that build; if it fails, no server is built.
`scripts/server-smoke.sh` starts every binary on its own platform and checks both,
and `scripts/package-server.sh` packs them. The names carry no version, so that
`releases/latest/download/<name>` always works; the documentation links to them.

Avoid waiving `macos` for a stable release: without an `appcast.xml`, Mac players
installed before the beta channel find no updates until the next stable release
that has one.

In `allow_missing`, `server-macos` and `server-windows` waive one platform. The
macOS server test suite counts as `server-macos`. `server` waives the
archives as a whole, Linux included. Checks to run on a published release, and
the signing secrets, are in `docs/release.md`.

### Fixed issues

Once the release is published, the workflow finds every issue it fixes and
marks it. "Fixes" means an issue closed as completed by a PR merged since the
previous release. For a beta or rc that is the previous release of any kind; for
a stable release it is the previous stable one, so the range covers all of its
betas. Each issue:

- goes on milestone `vX.Y.Z`, which is created by the first beta and closed by
  the stable release
- gets one comment, which notifies its subscribers: "Fixed in v0.19.0-beta.3."
  from the first release that carries the fix, beta or stable. Later releases
  of the same version only update the milestone.

Only issues linked to a PR are found, through a closing keyword or the
Development sidebar. Add anything closed by a direct commit to the milestone by
hand.

To backfill a release or re-run a failed attempt (nothing is posted twice):

```bash
gh workflow run release-mark-fixed-issues.yml --repo getmydia/mydia \
  -f tag=v0.19.0-beta.3
```

Add `-f dry_run=true` to print the plan without writing anything.

Locally, `scripts/release-mark-fixed-issues.sh --dry-run <tag>` prints the same
plan.

### Dispatch inputs

| Input | Default | Effect |
| --- | --- | --- |
| `version` | required | Tag of an existing draft release. Ignored when `dry_run` is set. |
| `dry_run` | `false` | Build everything without publishing, pushing images, or uploading to stores (see "Rehearsing"). |
| `accept_drift` | `false` | Proceed even though master has moved past the commit the draft targets. |
| `allow_missing` | `""` | Comma-separated platforms whose failure must not block publish: `android`, `ios`, `macos`, `windows`, `linux`, `appimage`, `flatpak`, `docker`, `server`, `server-macos`, `server-windows`. |

### Patch releases

A patch release's GitHub notes carry the preceding minor's notes as well, so
someone reading the release page sees the whole story. The bundled file still
holds only the patch's own changes, so the app never shows the same content
twice. Concatenate at release time:

```bash
cat crates/features/system/priv/changelog/0.13.1.md crates/features/system/priv/changelog/0.13.0.md > /tmp/notes.md

gh release create v0.13.1 \
  --repo getmydia/mydia \
  --target "$SHA" \
  --draft \
  --notes-file /tmp/notes.md
```

### Rehearsing

The server archives, the Sparkle appcast, and the Windows installer are mostly built
during a release, which historically meant discovering breakage while shipping. A
rehearsal builds everything from master without side effects:

```bash
gh workflow run release.yml --repo getmydia/mydia -f dry_run=true
```

A rehearsal builds every server image without pushing to ghcr, except the `-pg`
variant, which is only put together from the pushed images in a real release. It builds every player
artifact, packs the server archives, and generates and validates the appcast. It
signs and notarizes the macOS server binary only when all the Apple secrets are
set, and builds it unsigned otherwise. It skips signing and
notarizing the macOS player, the store uploads, the asset upload, the publish
step, and the docs and web player deploys. It needs no draft.

Run one before any release you care about, and after any change to
`release.yml`, the Dockerfile, or the player's platform directories.

The rehearsal does not exercise TestFlight or Play Store credentials, since it
stops before those calls. Credential expiry still surfaces for the first time
during a real release.

### The macOS update feeds

Two Sparkle feeds exist, and they serve different populations.

| Feed | Contents | Who reads it |
| --- | --- | --- |
| `releases/latest/download/appcast.xml` | One item, the newest stable | Apps installed before the beta channel shipped |
| `updates.mydia.dev/appcast.xml` | Up to 20 stable and beta items, plus the newest dev builds | Every app installed since |

The first is the per-release `appcast.xml` asset the `player-macos` job signs and
uploads. It must keep shipping on every release. It is the only route by which
an older install reaches a build that points at the new feed, and it is the
input the merged feed is built from. Its two validation steps, in
`player-macos.yml` and `release.yml`, assume a single item and must not be rewritten.

The second is rebuilt by `deploy-appcast.yml`, which `release.yml` calls after a
successful publish. It is regenerated from scratch each time, so re-running it is
always safe:

```bash
gh workflow run deploy-appcast.yml --repo getmydia/mydia
```

Run that after any release where the appcast job failed, and after manually
editing or deleting a release.

The Pages project must be created with `master` as its production branch,
for example `wrangler pages project create mydia-appcast --production-branch master`.
The deploy passes `--branch master` explicitly because the workflow checks
out a pinned commit and cannot infer a branch name. If the project's
production branch is anything else, every deploy lands on a preview URL and
`updates.mydia.dev` keeps serving the previous feed.

Because `releases/latest/download/` never resolves to a prerelease, a change to
`SUFeedURL` only reaches users through a **stable** release. Shipping such a
change in a prerelease migrates nobody.

**Backfill before the first release, not after.** Before cutting the first
release that ships an `SUFeedURL` pointing at `updates.mydia.dev`, dispatch
`deploy-appcast.yml` manually and confirm `https://updates.mydia.dev/appcast.xml`
serves a feed:

```bash
gh workflow run deploy-appcast.yml --repo getmydia/mydia
curl -fsSL https://updates.mydia.dev/appcast.xml
```

Doing this after that release ships instead of before it means every app that
updates in the meantime starts polling a URL serving nothing, and has no
recovery path until the feed exists.

### When the workflow refuses

**"Draft targets 'master', which is a branch, not a commit."**

The draft was created without `--target <sha>`. Pin it:

```bash
gh release edit v0.13.0 --repo getmydia/mydia --target "$(git rev-parse origin/master)"
```

**"N commit(s) landed on master after this draft was cut."**

Someone merged while the release was being prepared, so the notes no longer
describe what would ship. The run summary lists the commits. Either fold them in:

```bash
gh release edit v0.13.0 --repo getmydia/mydia --target "$(git rev-parse origin/master)"
# then update the notes to cover the new commits
```

Or ship the pinned commit as-is and leave the rest for the next release:

```bash
gh workflow run release.yml --repo getmydia/mydia -f version=v0.13.0 -f accept_drift=true
```

**"v0.13.0 has no bundled release notes at crates/features/system/priv/changelog/0.13.0.md in commit ab12cd34ef56."**

The notes PR from step 1 never got merged, or was merged after this draft was
already pinned. Write `crates/features/system/priv/changelog/0.13.0.md`, merge it, then re-pin the
draft to the new commit and dispatch again:

```bash
gh release edit v0.13.0 --repo getmydia/mydia --target "$(git rev-parse origin/master)"
gh workflow run release.yml --repo getmydia/mydia -f version=v0.13.0
```

**"Refusing to publish: windows (failure) did not succeed."**

A platform build failed. The release stays a draft and nothing was published.
Re-run the failed jobs from the Actions UI, which keeps the platforms that
succeeded.

If the failure is external and you need to ship without that platform, name it
explicitly:

```bash
gh workflow run release.yml --repo getmydia/mydia -f version=v0.13.0 -f allow_missing=windows
```

The published release then carries a note saying which assets are absent.

### Recovering from a failed release

Nothing is published until every gate passes, so a failed run leaves the draft
intact. Re-run the failed jobs, or fix the cause and dispatch again with the same
version.

Two things do survive a failed run. Docker images tagged `<version>`,
`<version>-amd64` and `<version>-arm64` may already be in ghcr, and the next attempt
overwrites them. The floating tags have not moved. And an iOS build may
already be in TestFlight, for internal testers only. The build number comes from the version, so a new dispatch
of the same version builds the same number, which App Store Connect rejects. When the iOS
job succeeded and another job failed, re-run the failed jobs instead of dispatching
again. When the iOS job itself failed after the upload, such as on a timeout waiting
for processing, a re-run is rejected too: dispatch with `-f allow_missing=ios`, and
once the release is published add the build to its external groups by hand in App
Store Connect.

## Releasing 0.21.x

The Elixir server's patch releases come from the `elixir` branch and its own
`release.yml`, with the notes in `priv/changelog/` there. Pin the draft to a
commit of that branch and dispatch it with `--ref elixir`:

```bash
gh workflow run release.yml --repo getmydia/mydia --ref elixir -f version=v0.21.1
```

Do this only while 0.21 is the newest stable release. The workflow also moves the
documentation's `latest` and the hosted web player, and does not check whether a
newer release is out before it does.

## Docker tags

One image serves SQLite and PostgreSQL. Every tag has a `-pg` counterpart, which is
the same image with `DATABASE_TYPE=postgres` as its default.

| Tag | Points at |
| --- | --- |
| `master`, `master-pg` | The newest commit on master whose Linux checks passed. Moved by `ci.yml`, not the release workflow. `next` is an alias of `master`. |
| `latest`, `latest-pg` | The newest published stable release. |
| `beta`, `beta-pg` | The newest published prerelease. |
| `0.13.0`, `0.13.0-pg` | That exact release. Never moves. |
| `0.13`, `0.13-pg` | The newest stable release on that minor line, until a newer line exists. |
| `0`, `0-pg` | The newest stable release on that major line. |

The floating tags only ever move forward. Publishing a v0.11.2 patch after
v0.12.0 applies `0.11.2` alone, and leaves `latest`, `0` and also `0.11` where
they were.

## Flatpak channels

The player publishes to three self-hosted OSTree repositories on Cloudflare R2.
A release picks stable or beta from the draft's prerelease flag, the same flag
that decides between the `beta` and `latest` Docker tags. Dev is published
only by `player-ondemand.yml` with `build_flatpak` enabled.

| Remote | Repo file | Fed by | History kept |
| --- | --- | --- | --- |
| `mydia` | `https://flatpak.mydia.dev/mydia.flatpakrepo` | Published stable release | 5 commits |
| `mydia-beta` | `https://flatpak.mydia.dev/mydia-beta.flatpakrepo` | Published prerelease | 2 commits |
| `mydia-dev` | `https://flatpak.mydia.dev/mydia-dev.flatpakrepo` | On-demand build with `build_flatpak` | 2 commits |

All three ship `dev.mydia.player`, distinguished by OSTree branch. The build
is `player-flatpak.yml` and the publish is `deploy-flatpak.yml`; both are
shared by `release.yml` and `player-ondemand.yml`. `flatpak-publish` runs
after `publish`, so a rehearsal never touches R2.

The manifest pins `org.gnome.Platform` 50 and the `llvm21` SDK extension built
for freedesktop 25.08. Those two move together: a newer GNOME runtime sits on a
newer freedesktop base and needs the matching LLVM extension. The pinned
runtime eventually goes end of life and nothing detects that automatically, so
check it when cutting a release.

Codecs come from `org.freedesktop.Platform.codecs-extra`, which the GNOME
runtime declares itself and flatpak installs automatically. The older
`org.freedesktop.Platform.ffmpeg-full` extension does not exist for freedesktop
25.08 and cannot be used with this runtime.

### Building one locally

`./dev player flatpak build` runs the same `flatpak-builder` invocation as the
`flatpak-build` CI job, then `install` and `run` deploy and launch it:

```bash
./dev player flatpak build      # 30-90 minutes cold
./dev player flatpak install    # installs --user from the staged repo
./dev player flatpak run
./dev player flatpak clean      # reclaims ~270M when you are done
```

Two things the bare `flatpak-builder` command does not do for you, and which
the wrapper handles:

- **appstreamcli must be present on the host.** `flatpak-builder` shells out to
  it during export, so without it the build fails at the very last step, after
  mpv, libplacebo, libass, Flutter and the Rust cdylib have all compiled. The
  wrapper resolves it alongside `flatpak-builder`, through `nix shell` when the
  host carries neither.
- **Build state goes in the main checkout, never a worktree.** The
  `.flatpak-builder` cache is then shared rather than rebuilt per worktree, the
  `staged` remote keeps resolving after a worktree is deleted, and the 80M
  `build-dir` stays away from the `dart-analyze` pre-commit hook, which does not
  read `.gitignore` and blocks every commit once it starts walking build output.

Override any of the three paths with `MYDIA_FLATPAK_BUILD_DIR`,
`MYDIA_FLATPAK_STATE_DIR` or `MYDIA_FLATPAK_REPO`.

### First-time setup

One-time operator actions. The release job fails without them.

1. Create an R2 bucket named `mydia-flatpak`, attach `flatpak.mydia.dev` to it
   and enable public access.
2. Create an R2 API token with object read and write on that bucket.
3. Generate the signing key on a trusted machine, not in CI. The
   `--pinentry-mode loopback` flag is required even for an unprotected key, or
   gpg fails with "No pinentry" on a headless machine:

   ```bash
   gpg --batch --pinentry-mode loopback --passphrase '' \
     --quick-generate-key "Mydia Flatpak Signing <releases@mydia.dev>" rsa4096 sign never
   KEYID=$(gpg --list-keys --with-colons releases@mydia.dev | awk -F: '/^fpr:/ {print $10; exit}')
   gpg --export-secret-keys --armor "$KEYID" | base64 | tr -d '\n' > flatpak-signing-key.b64
   gpg --export --armor "$KEYID" > player/flatpak/flatpak-signing-key.pub.asc
   echo "$KEYID"
   ```

4. Back up `flatpak-signing-key.b64` somewhere other than GitHub. See below.
5. Add the secrets `FLATPAK_GPG_PRIVATE_KEY` (contents of the `.b64` file),
   `FLATPAK_GPG_KEY_ID` (the fingerprint), `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID`
   and `R2_SECRET_ACCESS_KEY`.
6. Commit `player/flatpak/flatpak-signing-key.pub.asc`. The public half is not
   a secret, and `make-flatpakrepo.sh` embeds it in every repo file.

The existing `CLOUDFLARE_API_TOKEN` is a Pages deploy token and cannot do S3
auth against R2.

### Rolling back a bad Flatpak publish

Pruning keeps previous commits, so a bad publish is recoverable. From a machine
with the signing key and R2 credentials:

```bash
rclone sync r2:mydia-flatpak/stable ./live-repo --create-empty-src-dirs
ostree log --repo=live-repo app/dev.mydia.player/x86_64/stable
ostree reset --repo=live-repo app/dev.mydia.player/x86_64/stable <previous-commit>
flatpak build-update-repo --gpg-sign=$GPG_KEY_ID live-repo
./player/flatpak/sync-repo.sh ./live-repo r2:mydia-flatpak/stable
```

Anyone who already updated moves back on their next `flatpak update`.

### If the signing key is lost

The public key is pinned inside every `.flatpakrepo` users added, so a lost
private key breaks updates for every existing install. Recovery means shipping
new repo files and asking users to re-add the remote. Keep a backup outside
GitHub Actions.

## iOS TestFlight tracks

iOS ships through two App Store Connect external groups. The names are matched
exactly by App Store Connect, and `Pre-release` carries a hyphen and a capital
P:

| Group | Public link | Receives |
| --- | --- | --- |
| `Beta` | `https://testflight.apple.com/join/KFSYxaQP` | stable releases, refresh builds |
| `Pre-release` | `https://testflight.apple.com/join/XTvarNBK` | everything |

The `Beta` group holds the link published in the README, on the site and in the
user documentation, which is why it carries stable despite the name. The
`Pre-release` group is a superset rather than prereleases alone, so a tester
there receives a stable release as an ordinary update instead of sitting on a
beta until the next cycle opens.

`release.yml` and the refresh cron both build with `player-ios.yml`. A release
uploads for internal testers only, and its `ios-distribute` job adds that build to
the groups, picked from `is_prerelease`, once the release is published. The cron
rebuilds a release that is already out, so it distributes as it uploads.

### The refresh cron

TestFlight deletes a build 90 days after upload, and the installed app then
refuses to launch. The `Beta` group is topped up only by stable releases, and
the gap between v0.9.0 and v0.10.0 was 73 days.

`player-ios-refresh.yml` runs weekly. When the newest build passes 60 days it
rebuilds the current stable tag and uploads it to both groups, then records the
refresh as an `ios-refresh/YYYY-MM-DD` tag. `scripts/ios-refresh-due.sh` makes
that decision and `scripts/check-ios-refresh-due.sh` tests it, which is the only
way it can be tested: a `workflow_dispatch` workflow only triggers for a file on
the default branch, and schedules only run there, so nothing about this workflow
is exercisable from a pull request.

Refresh build numbers use the `+refresh.N` suffix from the "Versioning and
build numbers" table below, with `N` computed as `run_number % 99 + 1` rather
than by counting `ios-refresh/*` marker tags, so it never depends on this
workflow's own marker push landing. Two refreshes of the same marketing
version are at least 60 days, and therefore many scheduled runs, apart, so the
modulo does not repeat within that window. Apple rejects a reused build number
for a marketing version it already holds, which is exactly what a repeat
would risk.

To force one: `gh workflow run player-ios-refresh.yml -f force=true`. Add
`-f dry_run=true` to build without uploading or moving the marker tag.

## Release tracks

The player follows one of three tracks, picked in Settings:

| Track | Wire name | What it carries |
| --- | --- | --- |
| Stable | `stable` | Published releases. The default. |
| Beta | `beta` | Prerelease builds, a few weeks ahead of stable and less tested. |
| Dev | `dev` | Builds straight from development, published when a maintainer asks for one. Expect rough edges. |

The wire names, the labels and the descriptions above all come from
`player/lib/core/update/update_track.dart`, the one place that has to agree
with `releases.json` and the stored preference on what each track is called.

### The feed

`https://updates.mydia.dev/releases.json` describes each platform's newest
build on each track. It is generated in the same run as the macOS appcast, by
`scripts/appcast/generate.mjs` (deployed by `deploy-appcast.yml`), so the two
outputs can never disagree with each other. A platform with nothing published
on a track simply has no key for it; Windows and Linux have no `dev` key because
they publish no dev builds. Flatpak never appears in this feed at all: it
switches tracks through the OSTree remotes in "Flatpak channels" above,
never through a version check against this feed.

**Selecting a lower track never downgrades an install.** The stored track
only changes what the next check compares against; it never forces an install
by itself, and on Android the OS enforces the rest, since `versionCode` only
moves forward. A device that is already ahead of the chosen track just stays
there until that track publishes something newer. The in-app track picker
says as much, in the running build's own version number, whenever it detects
this.

### Dev builds

`player-ondemand.yml` is the only workflow that publishes to the dev track,
for Android and macOS and, with `build_flatpak`, for Flatpak. The Flatpak build goes
to the `mydia-dev` OSTree remote described in "Flatpak channels" and needs
nothing beyond the Flatpak secrets. The Android and macOS jobs upload the APK and the
DMG to the `mydia-dev-builds` R2 bucket (served at `https://dl.mydia.dev`) and rewrite
the bucket's `index.json`, keeping the five newest builds per platform and
deleting whatever falls out of that window in the same run. The run then calls
`deploy-appcast.yml`, which folds that index into `releases.json` and the macOS
builds into the appcast's `dev` channel. A missing or unreachable index is
treated as "no dev track" rather than a failed feed build, the same way a
release with no DMG is skipped rather than aborting the appcast.

**One-time operator action.** The `mydia-dev-builds` bucket, its public
hostname `dl.mydia.dev`, and an R2 token scoped to just that bucket
(`R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID`, `R2_SECRET_ACCESS_KEY`) are account
configuration that nothing in this repository creates. All three have to
exist before `player-ondemand.yml` is dispatched with Android or macOS enabled, or the
publish step fails loudly instead of silently skipping.

### Switching per platform

| Platform | Tracks offered | Switching |
| --- | --- | --- |
| Windows | Stable, Beta | In app, applies immediately |
| Linux (tarball, AppImage) | Stable, Beta | In app, applies immediately |
| Linux (Flatpak) | Stable, Beta, Dev | Shown, but not switchable in app: it hands back a `flatpak install` command to run instead |
| macOS | Stable, Beta, Dev | In app, through Sparkle's own channel setting |
| Android (sideloaded) | Stable, Beta, Dev | In app, applies immediately |
| Android (Play Store install) | None | No updater at all; see below |
| iOS | None | No in-app picker; switch by joining the other TestFlight group |
| Web | None | Served by your own Mydia server; nothing to switch |

Flatpak and iOS are the two platforms that cannot make the switch from inside
the app. Flatpak's branch lives outside the sandbox, so the settings screen
hands back the `flatpak install` command instead of pretending the tap
worked, the same command in "Flatpak channels" above. iOS has no in-app
picker at all, because a TestFlight build belongs to whichever external group
installed it; switching means joining the other group through the links in
"iOS TestFlight tracks" above instead.

A copy installed from the Play Store gets no update backend at all, not a
disabled one. This is deliberate, not a gap: Play forbids an app it
distributes from updating itself by any mechanism other than Play's own, so a
Play install goes without a track picker rather than risk shipping one that
works. The APK at `mydia.dev/download/android` is a sideloaded install and
updates itself, which is why it is the one the README links to.

## On-demand player testing builds

When testing changes on master or feature branches before cutting a formal
release, `.github/workflows/player-ondemand.yml` allows building, signing, and
distributing player binaries on demand across any combination of supported platforms.

### Dispatching

Trigger the workflow from the GitHub Actions UI ("Player / On-Demand Build") or via the GitHub CLI:

```bash
# Build iOS and Android from master, for TestFlight's internal testers and the dev track
gh workflow run player-ondemand.yml --repo getmydia/mydia

# Build a branch: dispatch on the branch itself (see "Branch builds")
gh workflow run player-ondemand.yml --repo getmydia/mydia \
  --ref feat/my-feature -f ref=feat/my-feature

# Build all platforms without uploading to stores
gh workflow run player-ondemand.yml --repo getmydia/mydia \
  -f build_macos=true -f build_windows=true -f build_linux=true \
  -f build_flatpak=true -f upload_to_stores=false

# Test build and sign pipeline without uploading (dry run)
gh workflow run player-ondemand.yml --repo getmydia/mydia -f dry_run=true
```

### Dispatch inputs

| Input | Type | Default | Description |
| --- | --- | --- | --- |
| `ref` | string | `master` | Git branch, commit SHA, or tag to build. |
| `build_ios` | boolean | `true` | Build iOS (TestFlight / IPA). |
| `build_android` | boolean | `true` | Build Android (signed APK). A master commit also publishes it to the dev track. |
| `build_macos` | boolean | `false` | Build macOS (signed and notarized DMG). A master commit also publishes it to the dev track. |
| `build_windows` | boolean | `false` | Build Windows (Inno Setup installer). |
| `build_linux` | boolean | `false` | Build Linux (`.tar.gz` bundle). |
| `build_appimage` | boolean | `false` | Build the Linux AppImage (artifact only). |
| `build_flatpak` | boolean | `false` | Build the Linux Flatpak and publish it to the `mydia-dev` channel (master commits only; see "Branch builds"). On `dry_run` it builds and rehearses signing but publishes nothing. |
| `upload_to_stores` | boolean | `true` | Upload iOS build to TestFlight (internal testers). |
| `version_override` | string | `""` | Custom version string (e.g. `0.14.0-dev.42`). If empty, auto-derived. |
| `dry_run` | boolean | `false` | Build without uploading or publishing anywhere. |

### Versioning and build numbers

Unless overridden by `version_override`, `scripts/ondemand-version.sh` derives
the version from the nearest release tag on the commit's first-parent line,
counting first-parent commits since it: `0.17.0-dev.42`
after `v0.16.0`, `0.17.0-beta.2.dev.3` after `v0.17.0-beta.2`.

Every workflow that mints a build number, this one, `release.yml`, and
`player-ios-refresh.yml`, calls the same `scripts/build-number.sh <version>` to
turn a version string into the integer that Android's `versionCode` and
Apple's `CFBundleVersion` both use:

    build = major*100_000_000 + minor*1_000_000 + patch*100_000 + slot

| Suffix | Slot | `N` |
| --- | --- | --- |
| `dev.N` | `N` | 0-9999 |
| `alpha.N` | `10_000 + N*1_000` | 0-19 |
| `beta.N` | `30_000 + N*1_000` | 0-29 |
| `rc.N` | `60_000 + N*1_000` | 0-29 |
| *(none, stable)* | `90_000` | |
| `+refresh.N` | `90_000 + N` | 1-99 |

A `.dev.K` tail on a prerelease (`beta.2.dev.3`) adds `K`, 1 to 999, so the build sorts
above that prerelease and below the next one. The patch number goes up to 9, the
minor up to 99 and the major up to 20; the script refuses anything larger.

The suffix keyword is case-insensitive and the dot before the counter is
optional (`rc13` parses the same as `rc.13`), because 36 tags predating this
scheme already used the bare form (`v0.8.1-rc13`, `v0.9.0-beta2`).
`+refresh.N` has no such history and always requires the dot.

Deriving the number from the version, instead of from `github.run_number` with
a per workflow offset the way this used to work, is what makes a track switch
possible on Android: the OS refuses to install a `versionCode` lower than the
one already running, so a number that follows version order is what lets a
device move from a dev build to a beta and on to the stable of the same
version. The old per workflow offsets were unrelated to version order, so an
on-demand build outranked every future release and permanently blocked
updates on any device that had installed one. `scripts/build-number.sh` is
the single source for this table; read it, not this page, before changing any
workflow that calls it.

Android test builds still are not uploaded to Google Play Console, but not for
the reason this used to say. They are the dev track's own build, published to
`https://dl.mydia.dev` and picked up by anyone who chose Dev in Settings (see
"Release tracks" above), which is a complete distribution path of its own.
Google Play's requirement that `versionCode` only increase no longer enters
into it: `scripts/build-number.sh` already keeps a dev build's number below
the next prerelease and the stable of the same version, so there is nothing left for
it to leapfrog.

### Branch builds

A commit that is not on master must be built from a run dispatched on its
branch (`--ref`). Dispatched from master, the workflow stops with an error:
a run's Actions cache scope is the ref it was dispatched on, so a branch build
started from master could write unreviewed code into the cache that release
builds restore.

Any ref can be built. When the commit is not on `origin/master`'s
first-parent history (`scripts/on-mainline.sh`), the run is in branch mode,
shown in the run summary, and publishes nowhere master's builds do:

- Android and macOS skip the R2 dev index, so dev-track devices never see the build.
  Take it from the run's artifacts. Their publish jobs, the only ones that take the
  `mydia-dev-builds-index` lock, are skipped, so they never queue a master build.
- `flatpak-publish` and `appcast` are skipped; the Flatpak bundle stays an
  artifact.
- macOS signs and notarizes as on master, since notarization shares no
  sequence or channel with master's builds, so the DMG opens without a
  Gatekeeper prompt. Before branch mode a branch build had to be a `dry_run`,
  which skips signing and notarization; a `dry_run` still does.
- iOS still uploads to TestFlight internal testers, but with
  `build_number_mode: after_latest`. App Store Connect rejects any upload whose
  `CFBundleVersion` is not above every earlier one, so a branch build numbered
  from master's sequence would block master's later builds. Instead it reads
  the highest upload while holding the TestFlight lock and goes just above it:
  `17000042` becomes `17000042.1`, then `17000042.2`. Master's next build is a
  later first-parent commit, so its integer (`17000043` or higher) still
  clears it. The TestFlight notes open with the branch and commit.

A master build's iOS upload uses `build_number_mode: fixed_or_after_latest`:
its version-derived number, unless TestFlight already holds a higher one. That
happens while a release is a draft. Its build is uploaded, but its tag only
exists once it is published, so master's dev builds still anchor on the
previous release (`0.19.0-dev.15`, `19000015`, behind the draft beta's
`19031000`). Such a build goes just above the highest upload (`19031000.1`),
as a branch build does, and the run warns. Once the release is published,
master's builds anchor on its tag and clear it again.

The one shared resource left is the `player-ios-testflight` lock: a release or
master iOS upload dispatched while a branch iOS build runs waits for it.

### Distribution channels

- **TestFlight Internal Testers:** When `upload_to_stores` is true, iOS builds are uploaded to App Store Connect without associating external tester groups (`distribute_external: false`). Builds are distributed immediately to App Store Connect internal team members, avoiding Apple's external Beta App Review delay.
- **Dev track:** Android and macOS builds of a master commit are published to the dev track, see "Dev builds" above.
- **Workflow Artifacts:** Every build but the iOS one is uploaded as GitHub Actions artifacts attached to the workflow run (retained for 30 days):
  - Android: signed release APK (`mydia-player-android-apk`) for 32-bit and 64-bit ARM, for sideloading on phones and TVs
  - macOS: signed and notarized DMG disk image
  - Windows: unsigned Inno Setup executable installer
  - Linux: the application folder, the AppImage, and the Flatpak's staged repository

## Release notes

Notes are authored into `crates/features/system/priv/changelog/<version>.md` and tracked in the
repository. The server compiles that file into its binary, and the draft's
GitHub notes are produced from it too. Nothing is generated from the commit
range.

The `## Player` section has a second consumer. `scripts/testflight-notes.sh`
extracts it during the release run and it becomes TestFlight's "What to Test",
so it is what beta testers read on their phones. Apple caps that field at 4000
characters; anything longer is trimmed to whole bullets with a link to the
release page. A prerelease, which ships no bundled file, gets a summary of the
commit subjects touching `player/` since the previous tag instead. The computed
text is echoed into the `Prepare` job's step summary on every run, including a
dry run, so it can be read before the build finishes.

A patch release's GitHub notes carry the preceding minor's notes as well as
its own, produced by concatenating the two bundled files. The bundled file
itself holds only the patch's own changes, since the app stacks releases
itself for anyone who skipped one.

## Metadata relay

The relay releases on a pushed tag rather than a dispatched draft, and its version is
independent of Mydia's. Production still runs the Elixir relay, from `metadata-relay/`
on the `elixir` branch, whose `deploy-relay.yml` triggers on tags matching
`metadata-relay-v*`:

```bash
git fetch origin elixir
git tag -a metadata-relay-v0.25.1 -m "Metadata Relay v0.25.1" origin/elixir
git push origin metadata-relay-v0.25.1
```

The Rust relay (`crates/relay`) takes over at the cutover. `relay-release.yml` builds it
from `relay-v*` tags, which must be on `master`, and pushes to the same image package.
Pushing one deploys it, so follow `docs/relay/cutover.md` for the first.
