# can-1

can-1 is the OVH VPS (Debian, single-node k3s) behind `relay.mydia.dev`, the
iroh relay, `grafana.mydia.dev`, Plausible, the nix cache
(`cache.mydia.dev`) and the board (`board.mydia.dev`). Everything on it is
described here, except secret values, which live in Bitwarden.

| Path | What it holds | Applied by |
| --- | --- | --- |
| `argocd/root.yaml` | the `can-1` root Application | `kubectl apply`, once |
| `argocd/apps/` | every Application, and the `mydia-infra` ApplicationSet | the root Application |
| `kubernetes/platform/` | ArgoCD itself, cert-manager issuers, external-dns, the `auth` sign-in proxy and landing page, the VictoriaMetrics stack, system-upgrade-controller | their Applications |
| `kubernetes/apps/` | mydia's services: iroh-relay, monitoring (Grafana, Prometheus), nix-cache, oauth2-proxy, board (Lific, at `board.mydia.dev`), plausible, backup | the `mydia-infra` ApplicationSet |
| `kubernetes/apps/metadata-relay/` | the metadata relay | by hand; Keel moves its image (below) |
| `secrets` | Bitwarden to cluster, for every Secret a person created | you |
| `host/` | the public-interface firewall, a host file rather than a cluster object | by hand |

cert-manager, Headlamp and Keel come straight from their Helm charts; their
Applications in `argocd/apps/` carry the chart version and values.

## Deploying

Merge to master. ArgoCD polls the repo and syncs within about three minutes.
The root Application picks up new files in `argocd/apps/` too, so adding a
service is a directory under `kubernetes/` plus an Application.

Two things a merge does not do:

- **Delete.** The root Application and the mydia apps run with `prune: false`.
  Removing a manifest leaves the live object behind; delete it by hand after
  the merge. Moving a resource between apps leaves the old app's
  `argocd.argoproj.io/tracking-id` annotation on it: rewrite it to name the
  new owner, or both apps report a SharedResourceWarning.
- **Deploy metadata-relay.** Keel owns its image tag at runtime, and the tag
  in `deployment.yaml` is deliberately stale, so it is not an ArgoCD app. A
  relay release is a `metadata-relay-v*` tag (see `metadata-relay/CLAUDE.md`);
  Keel rolls it out within five minutes. Change its other manifests with
  `kubectl apply -f <file>`, never `apply -k` on the directory, which would
  roll the image back until Keel's next poll.

## Secrets

Secret values are never in git. The source of truth is the Bitwarden folder
`can-1`: one Secure Note per Kubernetes Secret, named `<namespace>/<secret>`,
whose notes hold the keys as `KEY=value` lines.

```bash
rbw unlock
infra/secrets diff                          # which keys differ (names only, never values)
infra/secrets apply                         # every item in the folder
infra/secrets apply plausible/plausible-secrets
```

`apply` uses server-side apply with field manager `infra-secrets`: it adds,
changes and removes only the keys it wrote, so a key set on the live Secret by
hand survives, and `diff` reports it as "extra". It renders every item before
writing any, so one malformed item changes nothing.

To add or change a secret, edit the item in the Bitwarden web vault or app,
then `infra/secrets apply <ns>/<name>` and restart whatever reads it. rbw-ng
1.20 can also create one, with the `KEY=value` lines on stdin:
`rbw add --secure-note --folder can-1 <ns>/<name>`. rbw 1.15 cannot (our
Vaultwarden rejects ciphers without `encryptedFor`), so `infra/secrets seed`,
the one-time import from the cluster, writes through the official `bw` CLI.

Secrets a controller generates are not in Bitwarden and need nothing on a
rebuild: cert-manager's CA and ACME account keys, TLS certificates, ArgoCD's
own secrets and service-account tokens.

The three Secrets that used to be SOPS files in the old platform repo
(`auth/oauth2-proxy`, `cert-manager/cloudflare-api-token`,
`external-dns/cloudflare-api-token`) carry
`argocd.argoproj.io/sync-options: Prune=false`. Leave it: their apps prune.

## Updates

- **Container images**: Dependabot, weekly, for the directories listed in
  `.github/dependabot.yml`. That file also lists what is left out on purpose
  and why (metadata-relay, iroh-relay, niks3, external-dns).
- **Helm charts and release URLs** (cert-manager, Headlamp, Keel, ArgoCD,
  system-upgrade-controller): Renovate, weekly, through
  `.github/workflows/infra-renovate.yml`. Patch bumps merge on their own once
  every check is green (`dependabot-auto-merge.yml`); anything bigger waits
  for a human. Keel's `image.tag` value is not seen by Renovate: bump it with
  the chart.
- **k3s and its bundled Traefik**: system-upgrade-controller, newest patch on
  the channel in `kubernetes/platform/system-upgrade/k3s-plan.yaml`,
  Monday to Thursday 02:00-03:30 UTC.
- **Debian**: unattended-upgrades on the host, rebooting at 04:00 UTC when
  needed.

Grafana alerts on stalled updates, by email to ops@mydia.dev
(`kubernetes/apps/monitoring/grafana-alerting-configmap.yaml`). Grafana reads
that file only when it starts: after changing it, wait until ArgoCD has synced
the merge commit, then restart Grafana.

```bash
kubectl --context k3s-can1 -n argocd get app mydia-monitoring -o jsonpath='{.status.sync.status} {.status.sync.revision}{"\n"}'
kubectl --context k3s-can1 -n monitoring rollout restart deploy/grafana
```

## Access

`ssh root@can-1` over Tailscale. The kube context is `k3s-can1`. Its client
certificate expires; refresh it from `/etc/rancher/k3s/k3s.yaml` on the host
(`kubectl config set-cluster` / `set-credentials --embed-certs`), or run
`ssh can-1 sudo k3s kubectl ...` meanwhile.

ArgoCD (`/argocd`), Headlamp (`/headlamp`) and the landing page are on
`https://can-1.bat-boa.ts.net` over Tailscale, behind the `auth` sign-in proxy.

## Rebuilding from nothing

1. A Debian VPS on Tailscale. Install the firewall before k3s so the API
   server and kubelet are never public:
   ```bash
   scp infra/host/public-guard.nft root@<host>:/etc/nftables.d/
   scp infra/host/public-guard.service root@<host>:/etc/systemd/system/
   ssh root@<host> 'mkdir -p /etc/systemd/system/k3s.service.d'
   scp infra/host/k3s-requires-public-guard.conf \
     root@<host>:/etc/systemd/system/k3s.service.d/public-guard.conf
   ssh root@<host> 'systemctl daemon-reload && systemctl enable --now public-guard'
   ```
   The drop-in makes k3s refuse to start while the rules are not loaded.
   It is a denylist in its own table: it drops new connections on `ens3` to
   SSH, LLMNR (5355), the API server, the kubelet, the node exporter,
   flannel's VXLAN port and the NodePort range, and nothing else. Never
   `flush ruleset` on this host: kube-proxy and flannel keep their rules in
   nftables too.
2. k3s, on the channel `k3s-plan.yaml` names, bound to the Tailscale address
   (`<ts-ip>`, from `tailscale ip -4`) the way can-1 runs it:
   ```bash
   ssh root@<host> "curl -sfL https://get.k3s.io | INSTALL_K3S_CHANNEL=v1.36 \
     INSTALL_K3S_EXEC='server --node-ip=<ts-ip> --advertise-address=<ts-ip> \
       --flannel-iface=tailscale0 --tls-san=<ts-ip> --tls-san=<public-ip>' sh -"
   ```
   Copy `/etc/rancher/k3s/k3s.yaml` into your kubeconfig as context
   `k3s-can1`, with the server changed to `https://<ts-ip>:6443` (a name the
   API certificate covers through `--tls-san`).
3. The metadata-relay namespace, which no ArgoCD app creates, then ArgoCD,
   then the root Application, which brings up everything else:
   ```bash
   kubectl --context k3s-can1 apply -f infra/kubernetes/apps/metadata-relay/namespace.yaml
   kubectl --context k3s-can1 apply --server-side -k infra/kubernetes/platform/argocd
   kubectl --context k3s-can1 apply -f infra/argocd/root.yaml
   ```
4. Secrets, once ArgoCD has created the namespaces (`kubectl get ns` lists
   every namespace in `infra/secrets diff`'s output). Leave out the backup
   job's until the data is restored: a backup of the empty services would
   expire old snapshots, perhaps the one to restore.
   ```bash
   names=$(rbw list --raw |
     jq -r '.[] | select(.folder == "can-1") | .name' | grep -v '^backup/') &&
     infra/secrets apply $names
   ```
   The `&&` matters: with no names, `apply` takes every item, the backup
   job's included, and `grep` fails when the list is empty.
   Pods that started without their Secret need a `rollout restart`.
5. metadata-relay, by hand:
   ```bash
   kubectl --context k3s-can1 apply -k infra/kubernetes/apps/metadata-relay --dry-run=client -o json |
     jq '.items |= map(select(.kind != "IngressRoute"))' |
     kubectl --context k3s-can1 apply -f -
   ```
   This leaves out its two routes, so the relay stays unreachable until its
   data is restored: anything a user saved in the empty one would be lost to
   the restore. Keel moves it to the newest image within five minutes.
6. DNS: external-dns writes the Cloudflare records, but the public address
   `149.56.129.39` is hard-coded as the record target in several manifests
   (`grep -rn 149.56.129.39 infra/`). On a new address, change them all in
   one PR; external-dns follows within a minute of the sync. The tailnet
   name in `kubernetes/platform/auth/oauth2-proxy.yaml`'s `--redirect-url`
   changes only if the Tailscale machine name does.

Persistent data lives on local-path volumes on the host. The relay, the board
and Plausible come back from the nightly backup: bring the workloads up empty
with the steps above, follow "Restoring" in
[`kubernetes/apps/backup/README.md`](kubernetes/apps/backup/README.md), then
open the relay and turn the backup on:

```bash
kubectl --context k3s-can1 apply -f infra/kubernetes/apps/metadata-relay/ingress.yaml
infra/secrets apply backup/backup-secrets
```

Metrics history and the nix cache's Postgres are not backed up and start empty; empty
the `mydia-nix-cache` bucket too, since nothing would ever clean up its old
objects.

## Backups

A CronJob backs up the relay, the board and Plausible to Cloudflare R2 with
restic every night at 01:00 UTC and keeps 30 days
([`kubernetes/apps/backup/`](kubernetes/apps/backup/README.md)). Grafana emails
when none has succeeded for 36 hours. OVH's own backup of the whole server is
a second layer, which nothing on can-1 can delete.

## Troubleshooting

```bash
kubectl --context k3s-can1 -n argocd get applications      # sync and health per app
kubectl --context k3s-can1 get certificates -A             # TLS
kubectl --context k3s-can1 -n cert-manager logs deploy/cert-manager
kubectl --context k3s-can1 -n external-dns logs deploy/external-dns
kubectl --context k3s-can1 -n kube-system port-forward svc/keel 9300:9300
```
