# Metadata relay cutover (Elixir to `mydia-relay`)

Runbook for spec section 9.2 (https://board.mydia.dev/NEXT/pages/171). The Rust relay is a drop-in: same image name, port, volume layout, environment and Redis keys. Set `RELAY` to the production base URL below. The Elixir relay lives on the `elixir` branch: `<mydia-repo>` is a checkout of this repository with that branch (`git worktree add ../mydia-elixir origin/elixir`).

## Before the tag

- [ ] **Drift.** List what the Elixir relay changed since the pin and port it to `crates/relay`, then move the pin:
  `git -C <mydia-repo> diff $(cat parity/relay/COMMIT)..<new-commit> -- metadata-relay`
  Update `parity/relay/COMMIT`, regenerate fixtures (`scripts/relay-fixtures.sh <mydia-repo>`), and refresh `replay.patch` if it no longer applies.
- [ ] **Freeze** the Elixir relay: no more `metadata-relay-v*` tags and no merges under `metadata-relay/` on the `elixir` branch until cutover is done.
- [ ] **Replay is clean.** `devenv shell -- scripts/relay-replay.sh <mydia-repo>` ends with no unexplained difference. It needs Elixir and mix, so it is a manual step, not a CI job.
- [ ] **Parity.** `cargo nextest run --workspace --profile ci` then `cargo run -p mydia-parity -- check --junit target/nextest/ci/junit.xml`: every `crates/relay` entry is `verified`.
- [ ] **Snapshot the PVC.** Nothing else backs this data up. As root on can-1, while the relay runs (`SRC` is the volume's directory under `/var/lib/rancher/k3s/storage`, `DEST` a directory under `/var/backups/metadata-relay` that does not exist yet; it gets mode 0700 because the data holds IP addresses and feedback contacts):
  ```sh
  export SRC DEST
  bash -eu <<'EOF' && echo SNAPSHOT OK
  mkdir -m 0700 "$DEST"
  sqlite3 -readonly "$SRC/metadata_relay.db" ".timeout 5000" ".backup $DEST/metadata_relay.db"
  cp -a "$SRC/player_logs" "$SRC/backup" "$DEST/"
  test "$(sqlite3 -readonly "$DEST/metadata_relay.db" "PRAGMA quick_check")" = ok
  diff -r "$SRC/player_logs" "$DEST/player_logs"
  diff -r "$SRC/backup" "$DEST/backup"
  EOF
  ```
  It stops at the first failure, so only `SNAPSHOT OK` means a complete copy. While the relay runs, `diff` can also fail on a file written since the copy; run it again into another new directory.

  A backup slot or log chunk written between the two copies can leave a row without its file, so this copy is for the rehearsal and a disaster. The one to roll back to is the final snapshot, taken with the relay stopped (see "Tag and deploy").
- [ ] **The image makes outbound TLS calls.** Build the release image and call a public, TLS-backed route through it (Open Library needs no key), expecting a 200 with a JSON body. Only a 200 proves the call: the relay answers 400 itself when a parameter is missing, and passes on an upstream's 400 too. Without this, the image's TLS roots are first exercised in production:
  ```sh
  docker build -f Dockerfile.relay -t mydia-relay:pre-cutover .
  docker run --rm -d --name relay-tls -p 4001:4001 \
    -e MYDIA_RELAY_ENV=dev -e SQLITE_DB_PATH=/data/relay.db mydia-relay:pre-cutover
  curl -s -o /dev/null -w '%{http_code}\n' 'http://localhost:4001/openlibrary/search?q=test&limit=1'   # 200
  docker logs relay-tls; docker stop relay-tls
  ```
- [ ] **Rehearse on can-1.** There is no staging, and the tests and the replay use fake upstreams, so this is the only check of the real TVDB, TMDB, SubDL and SMTP credentials before the switch. Run the image as a separate pod in the `metadata-relay` namespace, with the relay's ConfigMap and Secret, `REDIS_URL` set to empty and a copy of the snapshot (owner 1000:1000) at `/data`:
  - never mount the live volume: the sweepers delete old vaults and logs;
  - give it none of the Service's selector labels, or it receives live traffic;
  - set a memory limit (256Mi is plenty): the host has no swap.

  Through `kubectl port-forward`, check that it logs in to TVDB, that TMDB, TVDB and subtitle answers equal production's, that the dashboards show the copied data, that a pairing claim round trip works and that a test `POST /feedback` arrives by mail. Then delete the pod and its copy.
- [ ] Keep the last Elixir image tag (`metadata-relay-v0.25.0`, image `ghcr.io/getmydia/mydia/metadata-relay:0.25.0`) at hand for rollback.
- [ ] **Take Keel out of the loop.** The Deployment carries `keel.sh/policy: major`, `keel.sh/trigger: poll` and `keel.sh/pollSchedule: "@every 5m"`. Keel's semver policy treats `1.0.0` as an upgrade over any `0.25.x`, so while the policy stands **Keel deploys the Rust relay by itself within about 5 minutes of the tag push**, with no chance to take the final snapshot. Stop it before the tag:
  ```sh
  kubectl -n metadata-relay annotate deploy/metadata-relay keel.sh/policy=never --overwrite
  ```
  then push the tag, wait for `relay-release.yml` to publish `1.0.0`, and deploy by hand, with the final snapshot in between:
  ```sh
  kubectl -n metadata-relay scale deploy/metadata-relay --replicas=0
  kubectl -n metadata-relay get pods   # wait until the relay pod is gone
  # on can-1: repeat the snapshot commands above into a new directory, and go on only after SNAPSHOT OK
  # copy it to another host (it shares a disk with the original), and go on only when the checksums match
  kubectl -n metadata-relay set image deploy/metadata-relay \
    metadata-relay=ghcr.io/getmydia/mydia/metadata-relay:1.0.0
  kubectl -n metadata-relay scale deploy/metadata-relay --replicas=1
  kubectl -n metadata-relay rollout status deploy/metadata-relay
  ```
  If the snapshot or the copy fails, stop before `set image` and go back to Elixir: leave the image as it is, scale to 1 and check that `/health` answers `0.25.0`. Keep Keel at `never` for as long as production stays on Elixir, since `major` would deploy the published `1.0.0`.

  Restore `keel.sh/policy=major` once the smoke check passes (see "Restoring Keel" below).
- [ ] Never `kubectl apply -k` the `mydia` manifests during cutover: the Deployment there pins an old Elixir tag, so an apply rolls production back to it (the manifest says so too). Use `kubectl annotate`, `set image` or `patch`.

## Tag and deploy

- [ ] Check `crates/relay/Cargo.toml` is `1.0.0`, then tag: `git tag relay-v1.0.0 && git push origin relay-v1.0.0`. `relay-release.yml` pushes `1.0.0`, `1.0`, `1` and `latest`, for amd64 and arm64, with provenance.
- [ ] Deploy with the commands above. The relay runs with the existing environment plus `MYDIA_RELAY_ENV=prod` (the image sets it already; confirm the Deployment does not override it). Production boot checks then require `RENDEZVOUS_MASTER_PEPPER` (and, up to 1.0.0, `DASHBOARD_USERNAME` and `DASHBOARD_PASSWORD`; see "Dashboard sign-in" below).
- [ ] `kubectl logs` shows no `RELAY_UPSTREAM_... is set in prod` warning. Those test-only overrides send the TMDB, TVDB and SubDL keys to another host; remove any from the ConfigMap.
- [ ] `kubectl logs` shows the schema adopted (the Elixir database is taken over without changes) and `Running MetadataRelayWeb.Endpoint on 0.0.0.0:4000` (the ConfigMap sets `PORT`; the image's default is 4001).

## Smoke check

```sh
RELAY=https://relay.mydia.dev

# 1. Health: 200, version 1.0.0
curl -si $RELAY/health

# 2. A TMDB route twice: the second answer comes from the cache (faster)
curl -s -o /dev/null -w '%{http_code} %{time_total}s\n' "$RELAY/tmdb/movies/550"
curl -s -o /dev/null -w '%{http_code} %{time_total}s\n' "$RELAY/tmdb/movies/550"

# 3. Client config
curl -si $RELAY/client-config

# 4. Pairing v2 round trip (store, get, delete, get again = 404)
KEY=$(openssl rand -hex 32)
curl -si -X POST $RELAY/pairing/v2/claim -H 'content-type: application/json' \
  -d "{\"lookup_key\":\"$KEY\",\"sealed\":\"c2VhbGVkIGJveA\"}"
curl -si $RELAY/pairing/v2/claim/$KEY
curl -si -X DELETE $RELAY/pairing/v2/claim/$KEY
curl -si $RELAY/pairing/v2/claim/$KEY

# 5. Backup vault lookup (an unknown handle answers the normal miss, not 5xx)
curl -si -X POST $RELAY/backup/v1/lookup -H 'content-type: application/vnd.mydia.backup' \
  -d '{"handle":"bm8gc3VjaCBoYW5kbGU"}'

# 6. Each dashboard without a session, from 1.1.0 on: 401 for curl, 303 to auth.mydia.dev for a browser
for p in /feedback /installs /logs /errors /logs/raw; do
  curl -s -o /dev/null -w "$p %{http_code}\n" $RELAY$p
  curl -s -o /dev/null -w "$p %{http_code} %{redirect_url}\n" -H 'accept: text/html' $RELAY$p
done
# On 1.0.0, the dashboards take basic auth instead: expect 200, and 401 without it
for p in /feedback /installs /logs /errors; do
  curl -s -o /dev/null -w "$p %{http_code}\n" -u "$DASHBOARD_USERNAME:$DASHBOARD_PASSWORD" $RELAY$p
done
```

- [ ] Sign in to the dashboards in a browser once (styling, resolve and mute buttons on `/errors`).
- [ ] Point a real Mydia server at the relay: a metadata search, a pairing, a feedback post.
- [ ] Watch error logs and the 5xx rate for an hour.

## Dashboard sign-in

Since 1.1.0 the dashboards take a GitHub sign-in, for members of the `getmydia` organization, instead of `DASHBOARD_USERNAME` and `DASHBOARD_PASSWORD`. The relay asks the `oauth2-proxy` app, the one in front of Grafana, whether a request's cookies are a live session, so it needs no OAuth app or secret of its own.

- [ ] Before 1.1.0 runs (Keel may be the one to start it), apply the two URLs. The relay reads them at boot, and 1.0.0 ignores them:
  ```sh
  kubectl --context k3s-can1 apply -f infra/kubernetes/apps/metadata-relay/configmap.yaml
  ```
  Without them 1.1.0 still boots and serves everything else, but its dashboards answer 503 and the log says `Dashboards are off`. Apply them and `rollout restart` the Deployment.
- [ ] After it: the log says `Dashboards require a GitHub sign-in`, and step 6 of the smoke check passes.
- [ ] Once no rollback to 1.0.0 or Elixir is planned (both refuse to boot without them), remove `DASHBOARD_USERNAME` and `DASHBOARD_PASSWORD` from the Bitwarden item `metadata-relay/metadata-relay-secrets` and run `infra/secrets apply metadata-relay/metadata-relay-secrets`.

## Rollback

Storage and Redis are byte-compatible, so the Elixir relay resumes on the same volume.

Keel must be stopped first. While its policy is `major`, it sees `1.0.0` in the package as newer than any `0.25.x` and rolls the Deployment forward again within about 5 minutes, back onto the image you are rolling back from. Retagging an Elixir image as `latest` does nothing under a semver policy.

- [ ] Stop Keel for this Deployment:
  ```sh
  kubectl -n metadata-relay annotate deploy/metadata-relay keel.sh/policy=never --overwrite
  ```
- [ ] Re-point the Deployment at the last Elixir image and wait for it:
  ```sh
  kubectl -n metadata-relay set image deploy/metadata-relay \
    metadata-relay=ghcr.io/getmydia/mydia/metadata-relay:0.25.0
  kubectl -n metadata-relay rollout status deploy/metadata-relay
  ```
- [ ] If anything looks wrong with the data after running Rust, restore the final snapshot. This loses everything written since it was taken. Scale to 0 and wait until the pod is gone, then on can-1 as root (`SRC` and `DEST` as in the snapshot step):
  ```sh
  export SRC DEST
  bash -eu <<'EOF' && echo RESTORE OK
  OLD="$SRC/before-restore-$(date -u +%Y%m%dT%H%M%SZ)"   # a new one for each run
  mkdir "$OLD"
  # The old -wal and -shm must go too: SQLite would replay them into the restored file.
  for f in metadata_relay.db metadata_relay.db-wal metadata_relay.db-shm player_logs backup; do
    [ ! -e "$SRC/$f" ] || mv "$SRC/$f" "$OLD/"
  done
  cp -a "$DEST/metadata_relay.db" "$DEST/player_logs" "$DEST/backup" "$SRC/"
  test "$(sqlite3 -readonly "$SRC/metadata_relay.db" "PRAGMA quick_check")" = ok
  diff -r "$DEST/player_logs" "$SRC/player_logs"
  diff -r "$DEST/backup" "$SRC/backup"
  # Last, so that it covers a -wal and -shm the check may have left.
  chown -R 1000:1000 "$SRC"/metadata_relay.db* "$SRC/player_logs" "$SRC/backup"
  EOF
  ```
  Scale back to 1 only after `RESTORE OK`. After a failure, keep the relay stopped, fix the cause and run the block again. Each run moves what it finds into its own `before-restore-<time>`, so the oldest one from this rollback holds the data from before the restore and later ones only partial copies. That data has no other copy: delete these directories only once the restored data looks right.
- [ ] Leave `keel.sh/policy=never` in place for as long as production should stay on Elixir.

### Restoring Keel

Set the policy back only when the newest semver tag in `ghcr.io/getmydia/mydia/metadata-relay` is the image production should run, since Keel moves to it within about 5 minutes:

```sh
kubectl -n metadata-relay annotate deploy/metadata-relay keel.sh/policy=major --overwrite
```

After a rollback that means: fix the Rust relay, publish a newer `relay-v1.0.x`, deploy it (by hand or by restoring the policy), and only then let Keel resume. To go back to Elixir for good instead, keep the policy at `never` (a newer Elixir tag would be `0.x`, which Keel's `major` policy never prefers over `1.0.0`).

## After a stable week

- [ ] Delete `parity/relay/replay.patch` and `scripts/relay-replay.sh` (and the relay-only parts of `parity/relay/` that nothing else uses).
- [ ] On the `elixir` branch: remove the Elixir relay's CI (`ci-relay.yml`) and release (`deploy-relay.yml`) workflows and mark `metadata-relay/` deprecated in favour of `crates/relay` on `master`. Leave `master`'s own `ci-relay.yml`, which tests the Rust relay.

## Shutdown

On SIGTERM the relay stops accepting connections, lets in-flight requests finish for up to 20 s, then stops its jobs. The Deployment sets no `terminationGracePeriodSeconds`, so Kubernetes' default 30 s grace period leaves the jobs about 10 s before SIGKILL. If the grace period is ever lowered below about 25 s, raise it back (or lower `SHUTDOWN_DRAIN` in `crates/relay/src/lib.rs`).

## Operational differences to know

From the ledger rulings; only the abuse limits change the wire contract.

- **TVDB at boot (R21).** As in Elixir, the relay exits 1 when its first TVDB login fails (Kubernetes restarts it), so a TVDB outage blocks boot. Kept on purpose for cutover; see the backlog below.
- **TVDB 401s (R41).** A 401 from TVDB is refreshed and retried once (Elixir retried without a bound), requests that hit a 401 together share one login, and at most one scheduled token refresh waits (Elixir added a timer per refresh). Clients see the same answers.
- **Redis (I2, R25).** Each Redis command has a 250 ms timeout; after a connection failure or a timeout Redis is skipped for 2 s and the in-memory fallback answers, so a Redis outage or hang costs a request at most about 250 ms every 2 s. Pairing falls back to memory where Elixir answered 500 or 404; a claim stored in memory during a Redis blip stays found after Redis recovers, and a claim deleted while Redis could not take the `DEL` stays deleted. Memory is per process: a second replica would not see those claims (one replica today).
- **Abuse limits.** Rust refuses what let one caller hurt the others: a
  rate limit keeps its own window (R44: Elixir's one-minute checks lift every
  hourly limit), a crash report over 256 KiB is a 413, a `node_addr` over 8 KiB
  is refused as `sealed` is, `/`, `.` and `..` in a path id no longer reach
  other TMDB, TVDB, MusicBrainz or Open Library endpoints, and a private route
  asked for with doubled slashes is not cached.
- **Upstream `Retry-After` (R43).** A 429 or 503 asking for more than 10 s is answered at once, as if retries ran out; Req would wait as long as asked.
- **Request bodies.** As Bandit, a request body must arrive at 1 000 000 bytes per 15 s or the request ends with a bare 408. A client that goes away mid-request no longer cancels a player-log ingest or a backup slot write half way: both finish.
- **Upstream overrides.** `RELAY_UPSTREAM_*` are for tests and the replay. In prod the relay logs a WARN at boot for each one set, naming it without its value.
- **Own crashes (R29).** Elixir stored its own 500-raising exceptions in ErrorTracker; the Rust relay answers the same 500 but stores nothing (no BEAM stacktraces). Server-side crash entries for the relay itself no longer appear in `/errors`; see the `tracing` logs. Crash reports posted to `/crashes/report` are stored as before.
- **Dashboard look (R33).** The dashboards share one layout in the look of the Mydia web app instead of Elixir's pages, and `/` is an overview of them. Regenerate `app.css` with `scripts/relay-css.sh` if templates gain classes.
- **Versions (R16, R14).** `/health` reports `1.0.0` instead of `0.25.x`, and upstream requests carry `metadata-relay v1.0.0` in the User-Agent.
- **Image.** Distroless, no shell and no `curl`, so there is no container `HEALTHCHECK` (probe `GET /health`) and no `kubectl exec` shell; no migration entrypoint (the binary adopts or installs the baseline itself).

## Post-cutover backlog

Known gaps kept for cutover (faithful to Elixir, or a deliberate cut). Fix them once Rust is the only relay.

- **R21: a TVDB login failure at boot exits the relay.** With the liveness probe and Keel, a TVDB outage during a rollout CrashLoops the relay and takes TMDB proxying, pairing and backups down with it. Make the first login non-fatal: start without a token, answer TVDB routes as "not running" (500) until a login succeeds, and retry on the 5 minute refresh schedule.
- **R29: the relay's own exceptions are not stored in ErrorTracker.** Elixir recorded its own 500-raising exceptions in `error_tracker_*`, so they appeared in `/errors`; Rust answers the same 500 but only logs them with `tracing`. Record them as ErrorTracker errors and occurrences (kind, reason, a Rust backtrace in place of the BEAM stacktrace) so `/errors` covers the relay again.
