# board

`https://board.mydia.dev` runs [Lific](https://github.com/VoidNullable/lific),
a single-binary issue tracker with markdown pages and a built-in MCP server.
It holds feature specs and implementation plans: an issue per feature, with
`Spec: <topic>` and `Plan: <topic>` pages beside it.

## Who can do what

- **Anyone** reads a *published* project, in the web UI and through the REST
  and MCP APIs, without an account. Publishing is a per-project switch
  (`PUT /api/projects/<id>` with `{"is_public": true}`, or the project's
  settings page).
- **Writing** needs an account with a role on the project. Sign-up is off
  (`allow_signup = false`), so the admin created on first boot is the only
  account until another is made:

  ```bash
  kubectl --context k3s-can1 -n board exec deploy/board -- \
    /opt/lific/lific --config /config/lific.toml user create \
    --username <name> --email <address> --password <password>
  kubectl --context k3s-can1 -n board exec deploy/board -- \
    /opt/lific/lific --config /config/lific.toml member add \
    --project MYD --user <name> --role maintainer
  ```

## Connecting an agent

MCP is at `https://board.mydia.dev/mcp`. Clients that do OAuth need only the
URL (`claude mcp add --transport http board https://board.mydia.dev/mcp`),
and the token they get acts as you. So does an API key bound to your account
(`key create --user <you>`): the activity log shows the account, not the key's
name. For an agent that should appear under its own name, give it a bot
account with a project role and bind the key to that:

```bash
lific() { kubectl --context k3s-can1 -n board exec deploy/board -c board -- \
  /opt/lific/lific --config /config/lific.toml "$@"; }
lific user create --bot --username <tool> --email <tool>@board.invalid \
  --password "$(head -c 24 /dev/urandom | base64)"
lific member add --project MYD --user <tool> --role maintainer
lific key create --name <tool> --user <tool>
```

Send the key as `Authorization: Bearer <key>`.

## Data and backups

Everything is `/data/lific/lific.db` plus `/data/lific/attachments/` on the
`board-data` local-path volume. Lific writes an hourly archive of both to
`/data/lific/backups` and keeps 24. Those archives are on the same disk, so
they cover a bad migration or a mistaken delete, not losing the host. The
nightly backup (`../backup`) copies the newest one off the host.

To take a copy by hand, fetch the newest archive from the host. `kubectl cp`
does not work here (the distroless image has no `tar`), and `lific dump`
refuses to write to `/dev/stdout`.

```bash
dir=$(kubectl --context k3s-can1 get pv \
  "$(kubectl --context k3s-can1 -n board get pvc board-data -o jsonpath='{.spec.volumeName}')" \
  -o jsonpath='{.spec.local.path}')
scp "root@can-1:$(ssh root@can-1 "ls -t $dir/lific/backups/*.tar.gz | head -1")" .
```

To restore one, put it on the volume as `lific/restore.tar.gz` and restart.
The `restore` init container runs `lific restore --force` before the server
starts, keeps the replaced database beside it as `lific.db.pre-restore-*`, and renames
the archive to `restored-<ts>.tar.gz` so the next restart does not repeat it.
A rollout restart works under ArgoCD's self-heal, where scaling to zero would
be undone, and the Recreate strategy stops the old pod first.

```bash
scp lific_<ts>.tar.gz "root@can-1:$dir/lific/restore.tar.gz"
ssh root@can-1 "chown 65532:65532 $dir/lific/restore.tar.gz"
kubectl --context k3s-can1 -n board rollout restart deploy/board
```

## Upgrading

There is no upstream image, so `deployment.yaml` fetches the release binary in
an init container and checks it against a pinned sha256. Change
`LIFIC_VERSION` and `LIFIC_SHA256` together, taking the hash from the release's
`sha256sums.txt`. Read the release notes before a major version: 3.0 changed
authorization and API routes, and a migrated database cannot be opened by the
previous version, so `dump` first.

## Secrets

`board/board-secrets` carries `LIFIC_INIT_ADMIN_NAME` and
`LIFIC_INIT_ADMIN_PASSWORD`, read only when the database does not exist yet.
The password is the admin's sign-in password until it is changed in the web UI.
