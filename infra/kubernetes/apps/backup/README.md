# backup: can-1's data, nightly, to R2

A CronJob runs [`backup.sh`](backup.sh) at 01:00 UTC. It stages a consistent
copy of each service's data and gives it to restic, which encrypts,
compresses, deduplicates and prunes. The repository is the private R2 bucket
`mydia-can1-backups`.

| Backed up | How |
| --- | --- |
| metadata-relay's database, vault files, player logs, keypair | `VACUUM INTO` while the relay runs, plus file copies; every vault file the database names must be there |
| board | Lific's newest hourly archive, unpacked; older than two hours is a failure |
| Plausible's Postgres | `pg_dump` |
| Plausible's ClickHouse | each table's definition and rows; dictionaries by definition only |

Not backed up: the relay's Redis (a cache), Prometheus and VictoriaMetrics,
Grafana (provisioned from this repository), the nix cache's Postgres
(bookkeeping for a cache CI rebuilds), and Kubernetes Secrets (Bitwarden).

Any failure stops the run before restic, so every snapshot holds every
service. Grafana emails when no run has succeeded for 36 hours.

**Retention is 30 days, and it is a promise about users' data.** Something a
user deletes from the relay leaves the backups when the last snapshot holding
it goes, which is why `prune` runs with `--max-unused 0`. Old snapshots expire
only when a new one succeeds: restic counts the 30 days back from the newest
snapshot, so while backups fail nothing expires. Fix a failing job promptly;
if it will stay broken, or backups stop for good, delete the old snapshots by
hand (`restic forget --prune --max-unused 0 <id>...`).

**The credentials on can-1 can read and delete the backups**, because restic
needs both to prune. R2's bucket locks would block deletion, but they also
block restic's own cleanup. OVH's backup of the server is the copy that
can-1 cannot touch. The job can also read every volume on can-1, not only the
ones it backs up: a claim cannot be mounted from another namespace, and the
volumes' directory names change with each new claim.

## Setting up

1. Create the bucket, with no public access, and an R2 API token with
   **Object Read & Write** on that bucket only.
2. Add the Bitwarden item `backup/backup-secrets` to the folder `can-1`, with
   the keys in [`secret.yaml.example`](secret.yaml.example), and
   `infra/secrets apply backup/backup-secrets`. Keep a second copy of
   `RESTIC_PASSWORD` outside Bitwarden: without it no backup can be read.
3. Create the repository once, from your own machine (below): `restic init`.
   The job never does it, so a wrong password or bucket fails instead of
   starting an empty repository.

## Using restic from your machine

```bash
export RESTIC_REPOSITORY=s3:https://67a60cd5057ea97341c77d16f7cd3100.r2.cloudflarestorage.com/mydia-can1-backups
export AWS_DEFAULT_REGION=auto
eval "$(rbw get --folder can-1 --raw backup/backup-secrets | infra/secrets render |
  jq -r '.data | to_entries[] | "export \(.key)=\(.value | @base64d | @sh)"')"
restic snapshots
```

## Running it now

```bash
job=backup-manual-$(date +%s)
kubectl --context k3s-can1 -n backup create job --from=cronjob/backup "$job"
kubectl --context k3s-can1 -n backup wait --for=create pod -l job-name="$job" --timeout=60s
kubectl --context k3s-can1 -n backup logs -f "job/$job" --pod-running-timeout=2m
```

A failed run retries twice. The staging copy needs about 1 GB of disk.

## Stopping it

Removing the app from Git leaves the CronJob running, because ArgoCD does not
prune here. After the removal has synced:

```bash
kubectl --context k3s-can1 -n backup delete cronjob backup   # and its running jobs
kubectl --context k3s-can1 -n backup get jobs,pods
```

Then revoke the R2 token.

## Restoring

Pick the snapshot yourself. `latest` may be one the job took after the data
was already lost, or from a rebuilt, still empty server. When rebuilding
can-1, apply `backup/backup-secrets` only after the data is restored: without
it the job cannot start.

```bash
restic snapshots
restic check
restic restore <id> --target restored    # relay/, board/, plausible/
k="kubectl --context k3s-can1"
volume() { $k get pv "$($k -n "$1" get pvc "$2" -o jsonpath='{.spec.volumeName}')" -o jsonpath='{.spec.local.path}'; }
```

`restored/` holds users' data unencrypted. Delete it when you are done.

**metadata-relay** (not an ArgoCD app, so scaling down sticks). Run it as a
script, with the lines above that define `k` and `volume`, so that a failed
copy never starts the relay on partial data. It can be run again from the
start.

```bash
set -euo pipefail
dir=$(volume metadata-relay metadata-relay-data)
old=before-restore-$(date +%s)
$k -n metadata-relay scale deploy/metadata-relay --replicas=0
$k -n metadata-relay wait --for=delete pod -l app.kubernetes.io/component=relay-service --timeout=60s
ssh root@can-1 "set -e; cd $dir; mkdir $old
  for f in metadata_relay.db* backup player_logs libp2p_keypair.bin; do if [ -e \$f ]; then mv \$f $old/; fi; done"
scp -r restored/relay/* "root@can-1:$dir/"
ssh root@can-1 "chown -R 1000:1000 $dir/metadata_relay.db $dir/backup $dir/player_logs $dir/libp2p_keypair.bin"
$k -n metadata-relay scale deploy/metadata-relay --replicas=1
```

The replaced files stay on the volume in `before-restore-*`. Delete those once
the relay is healthy.

**board**: pack the files and use its restore-on-boot (`../board/README.md`):

```bash
dir=$(volume board board-data)
tar -czf restore.tar.gz -C restored/board manifest.json lific.db attachments &&
  scp restore.tar.gz "root@can-1:$dir/lific/restore.tar.gz" &&
  ssh root@can-1 "chown 65532:65532 $dir/lific/restore.tar.gz" &&
  $k -n board rollout restart deploy/board
```

**plausible**: ArgoCD undoes a scale-down within seconds, so replace the data
while Plausible runs and restart it afterwards. Visits that arrive meanwhile
are lost. Run it as a script, so that it stops at the first error; it can be
run again from the start.

```bash
set -euo pipefail
k="kubectl --context k3s-can1"
pg() { $k -n plausible exec -i deploy/plausible-db -- psql -q -v ON_ERROR_STOP=1 -U plausible "$@"; }
pg -d postgres -c 'DROP DATABASE IF EXISTS plausible WITH (FORCE)' -c 'CREATE DATABASE plausible'
# The dump comes from a newer pg_dump than the server, which rejects this setting.
grep -v '^SET transaction_timeout = 0;$' restored/plausible/postgres.sql | pg -d plausible

ch() { $k -n plausible exec -i deploy/plausible-events-db -- clickhouse-client "$@"; }
ch -q 'DROP DATABASE IF EXISTS plausible_events SYNC'; ch -q 'CREATE DATABASE plausible_events'
cd restored/plausible/clickhouse
# Dictionaries read from tables, and some tables use dictionaries.
dictionaries=$(grep -l '^CREATE DICTIONARY' -- *.sql)
users=$(grep -l dictGet -- *.sql)
tables=$(printf '%s\n' *.sql | grep -vxF -e "$dictionaries" -e "$users")
for f in $tables $dictionaries $users; do
  t=${f%.sql}; ch < "$f"
  # An empty table has an empty file, which ClickHouse refuses to insert.
  if [ -s "$t.native" ]; then ch -q "INSERT INTO plausible_events.$t FORMAT Native" < "$t.native"; fi
done

$k -n plausible rollout restart deploy/plausible
```

Test a restore into throwaway containers every three months, and after
changing `backup.sh`.
