# planner

`https://planner.mydia.dev` runs [Lific](https://github.com/VoidNullable/lific),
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
  kubectl --context k3s-can1 -n planner exec deploy/planner -- \
    /opt/lific/lific --config /config/lific.toml user create \
    --username <name> --email <address> --password <password>
  kubectl --context k3s-can1 -n planner exec deploy/planner -- \
    /opt/lific/lific --config /config/lific.toml member add \
    --project MYD --user <name> --role maintainer
  ```

## Connecting an agent

MCP is at `https://planner.mydia.dev/mcp`. Clients that do OAuth need only the
URL (`claude mcp add --transport http planner https://planner.mydia.dev/mcp`),
and the token they get acts as you. For an agent that should show up under its
own name in the activity log, mint a key bound to your account and send it as
`Authorization: Bearer <key>`:

```bash
kubectl --context k3s-can1 -n planner exec deploy/planner -- \
  /opt/lific/lific --config /config/lific.toml key create --name <tool> --user <you>
```

## Data and backups

Everything is `/data/lific/lific.db` plus `/data/lific/attachments/` on the
`planner-data` local-path volume. Lific writes an hourly archive of both to
`/data/lific/backups` and keeps 24. Those archives are on the same disk, so
they cover a bad migration or a mistaken delete, not losing the host.

For an off-box copy, take the newest archive from the host. `kubectl cp` does
not work here (the distroless image has no `tar`), and `lific dump` refuses to
write to `/dev/stdout`.

```bash
dir=$(kubectl --context k3s-can1 get pv \
  "$(kubectl --context k3s-can1 -n planner get pvc planner-data -o jsonpath='{.spec.volumeName}')" \
  -o jsonpath='{.spec.local.path}')
scp "root@can-1:$(ssh root@can-1 "ls -t $dir/lific/backups/*.tar.gz | head -1")" .
```

`lific restore <archive>` puts one back; stop the pod first
(`kubectl -n planner scale deploy/planner --replicas=0`) and run it from a
debug pod that mounts the volume.

## Upgrading

There is no upstream image, so `deployment.yaml` fetches the release binary in
an init container and checks it against a pinned sha256. Change
`LIFIC_VERSION` and `LIFIC_SHA256` together, taking the hash from the release's
`sha256sums.txt`. Read the release notes before a major version: 3.0 changed
authorization and API routes, and a migrated database cannot be opened by the
previous version, so `dump` first.

## Secrets

`planner/planner-secrets` carries `LIFIC_INIT_ADMIN_NAME` and
`LIFIC_INIT_ADMIN_PASSWORD`, read only when the database does not exist yet.
The password is the admin's sign-in password until it is changed in the web UI.
