# Metadata relay cutover (Elixir to `mydia-relay`)

Runbook for spec section 9.2 (`docs/superpowers/specs/2026-12-16-metadata-relay-rust-design.md`). The Rust relay is a drop-in: same image name, port, volume layout, environment and Redis keys. Set `RELAY` to the production base URL below.

## Before the tag

- [ ] **Drift.** List what the Elixir relay changed since the pin and port it to `crates/relay`, then move the pin:
  `git -C <mydia-repo> diff $(cat parity/relay/COMMIT)..<new-commit> -- metadata-relay`
  Update `parity/relay/COMMIT`, regenerate fixtures (`scripts/relay-fixtures.sh <mydia-repo>`), and refresh `replay.patch` if it no longer applies.
- [ ] **Freeze** the Elixir relay: no more `metadata-relay-v*` tags and no merges under `metadata-relay/` until cutover is done.
- [ ] **Replay is clean.** `nix develop -c scripts/relay-replay.sh <mydia-repo>` ends with no unexplained difference. It needs Elixir and mix, so it is a manual step, not a CI job.
- [ ] **Parity.** `cargo nextest run --workspace --profile ci` then `cargo run -p mydia-parity -- check --junit target/nextest/ci/junit.xml`: every `crates/relay` entry is `verified`.
- [ ] **Snapshot the PVC**: the SQLite file with its `-wal` and `-shm`, `player_logs/` and `backup/`. Confirm the snapshot restores.
- [ ] **GHCR permissions.** The package `ghcr.io/getmydia/mydia/metadata-relay` was created by the mydia repo. In the package settings, grant the mydia-rs repository write access (Actions access), or the first push fails.
- [ ] Keep the last Elixir image tag (`metadata-relay-v0.25.x`) at hand for rollback.

## Tag and deploy

- [ ] Check `crates/relay/Cargo.toml` is `1.0.0`, then tag: `git tag relay-v1.0.0 && git push origin relay-v1.0.0`. `relay-release.yml` pushes `1.0.0`, `1.0`, `1` and `latest`, for amd64 and arm64, with provenance.
- [ ] Keel rolls the Deployment (about 5 minutes) with the existing environment plus `MYDIA_RELAY_ENV=prod` (the image sets it already; confirm the Deployment does not override it). Production boot checks then require `DASHBOARD_USERNAME`, `DASHBOARD_PASSWORD` and `RENDEZVOUS_MASTER_PEPPER`.
- [ ] `kubectl logs` shows the schema adopted (the Elixir database is taken over without changes) and `Running MetadataRelayWeb.Endpoint on 0.0.0.0:4001`.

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

# 6. Each dashboard with basic auth: expect 200 and HTML
for p in /feedback /installs /logs /errors; do
  curl -s -o /dev/null -w "$p %{http_code}\n" -u "$DASHBOARD_USERNAME:$DASHBOARD_PASSWORD" $RELAY$p
done
curl -s -o /dev/null -w '/feedback without auth %{http_code}\n' $RELAY/feedback   # 401
```

- [ ] Open the dashboards in a browser once (styling, resolve and mute buttons on `/errors`).
- [ ] Point a real mydia server at the relay: a metadata search, a pairing, a feedback post.
- [ ] Watch error logs and the 5xx rate for an hour.

## Rollback

Storage and Redis are byte-compatible, so the Elixir relay resumes on the same volume.

- [ ] Re-point the Deployment at the last Elixir image (`ghcr.io/getmydia/mydia/metadata-relay:0.25.x`), or retag it as `latest` and let Keel roll it. Do not push another `relay-v*` tag while rolled back, or Keel picks it up.
- [ ] If anything looks wrong with the data after running Rust, restore the PVC snapshot before resuming Elixir.

## After a stable week

- [ ] Delete `parity/relay/replay.patch` and `scripts/relay-replay.sh` (and the relay-only parts of `parity/relay/` that nothing else uses).
- [ ] In mydia: stop the Elixir relay's CI (`ci-relay.yml`) and release (`deploy-relay.yml`) workflows and mark `metadata-relay/` deprecated in favour of mydia-rs.

## Operational differences to know

From the ledger rulings; none changes the wire contract.

- **TVDB at boot (R21, R22).** As in Elixir, the relay exits 1 when its first TVDB login fails (Kubernetes restarts it), so a TVDB outage blocks boot. A 401 from TVDB is refreshed and retried without a bound, as before, so a persistent 401 spins against TVDB. Both are Elixir behaviour kept on purpose; candidates for a later improvement.
- **Pairing on Redis errors (R25).** On a Redis error pairing falls back to memory where Elixir answered 500 or 404. A claim stored in memory during a Redis blip is invisible to a second replica (one replica today).
- **Own crashes (R29).** Elixir stored its own 500-raising exceptions in ErrorTracker; the Rust relay answers the same 500 but stores nothing (no BEAM stacktraces). Server-side crash entries for the relay itself no longer appear in `/errors`; see the `tracing` logs. Crash reports posted to `/crashes/report` are stored as before.
- **Dashboard CSS (R33).** `app.css` is the Tailwind/daisyUI build of the pinned Elixir relay; minor styling drift is possible. Regenerate with `scripts/relay-css.sh` if templates gain classes.
- **Versions (R16, R14).** `/health` reports `1.0.0` instead of `0.25.x`, and upstream requests carry `metadata-relay v1.0.0` in the User-Agent.
- **Image.** Distroless, no shell and no `curl`, so there is no container `HEALTHCHECK` (probe `GET /health`) and no `kubectl exec` shell; no migration entrypoint (the binary adopts or installs the baseline itself).
