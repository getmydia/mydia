# can-1 infrastructure in one repo, secrets out of git

## Problem

can-1 (the OVH k3s host behind relay.mydia.dev, grafana, plausible, the nix
cache and the iroh relay) is described by two repositories:

- `getmydia/mydia` `infra/kubernetes/apps/*`: mydia's services, deployed by
  the `mydia-infra` ApplicationSet, plus metadata-relay applied by hand.
- `arsfeld/argocd` (private): the platform. ArgoCD itself, cert-manager and
  its ClusterIssuers, external-dns, the `auth` oauth2-proxy and landing page,
  Headlamp, the VictoriaMetrics stack, system-upgrade-controller, Renovate,
  plus the dead br-1/WhatsRev cluster and a Python provisioning CLI.

Four secrets live in `arsfeld/argocd` as SOPS files decrypted by ksops inside
ArgoCD's repo-server. Every other can-1 secret was created by hand or by
`infra/deploy`, and the only copy of most of them is the cluster.
`infra/deploy` also rebuilds `metadata-relay-secrets` from scratch, which has
already deleted hand-added keys once.

## Decisions

1. **One repo.** The can-1 platform moves into `getmydia/mydia` under
   `infra/`. `arsfeld/argocd` is archived. br-1, WhatsRev and the Python CLI
   are dropped, not moved.
2. **No secrets in git, encrypted or not.** ksops and the age key are removed
   from ArgoCD. The repo is public, so it carries no secret material at all.
3. **Bitwarden is the source of truth for secret values, read with `rbw`.**
   Folder `can-1`; one item per Kubernetes Secret, named `<namespace>/<name>`;
   the item's notes hold the keys as `KEY=value` lines. A script,
   `infra/secrets`, applies items to the cluster with server-side apply under
   its own field manager, so keys it never wrote (set by hand) survive.
   Controller-generated secrets (cert-manager CA and ACME keys, ArgoCD's own,
   service-account tokens, TLS certificates) are not stored.
4. **App-of-apps.** A root Application `can-1` syncs `infra/argocd/apps/`, so
   adding an Application is a merge, not a `kubectl apply`. The root itself is
   applied once by hand.
5. **Updates.** Dependabot keeps container images current, as it does for
   mydia's services today. Renovate, run weekly with a token from the
   existing GitHub App (`DEPENDABOT_APP_*`), bumps what Dependabot cannot
   read: Argo Application Helm charts and the release URLs in kustomizations.
   Its patch PRs merge through the existing `dependabot-auto-merge` gate,
   which waits on the full check rollup.
6. **`infra/deploy` is deleted.** `infra/README.md` becomes a runbook for
   rebuilding can-1 from nothing: k3s, ArgoCD, root app, secrets.
7. **Keel is adopted into git** as a Helm-chart Application
   (`infra/argocd/apps/keel.yaml`, the chart it was installed from), with
   prune off. metadata-relay stays on Keel and outside ArgoCD; moving it
   under ArgoCD is a separate change.

## Layout

```
infra/
  README.md                 runbook: layout, bootstrap, secrets, updates
  secrets                   rbw -> cluster (seed, diff, apply)
  argocd/
    root.yaml               the can-1 root Application (applied by hand)
    apps/*.yaml             every Application and the mydia-infra ApplicationSet
  kubernetes/
    apps/*                  mydia's services (unchanged)
    platform/
      argocd auth cert-manager external-dns observability system-upgrade
```

## Safety constraints

- `auth`, `cert-manager-config` and `external-dns` prune. Their SOPS secrets
  must carry `argocd.argoproj.io/sync-options: Prune=false` on the live
  object before any revision without them is synced, or ArgoCD deletes them
  and TLS renewal, DNS and sign-in fail.
- Repointing an existing Application at identical manifests in a new repo is
  a no-op; the tracking-id is the Application name, not the repo. The only
  intended live changes at cutover are the ksops removal from
  `argocd-repo-server` and `argocd-cm`.
- Cutover happens only after the PR is on master.
