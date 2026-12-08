# can-1 Infrastructure Consolidation Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Describe everything on can-1 from `getmydia/mydia` `infra/`, with secret values in Bitwarden instead of git, and archive `arsfeld/argocd`.

**Architecture:** Platform manifests move verbatim (minus ksops and SOPS files) into `infra/kubernetes/platform/`. Every Application moves to `infra/argocd/apps/`, repointed at `getmydia/mydia` master, under a hand-applied root Application. `infra/secrets` (bash, `rbw` + `jq` + `kubectl`) applies Bitwarden items as Secrets with server-side apply.

**Tech Stack:** k3s, ArgoCD 3.5, kustomize, rbw 1.15, jq, Renovate GitHub Action, Dependabot.

**Spec:** `design/specs/2026-12-07-can1-infra-consolidation-design.md`

## Global Constraints

- Kube context `k3s-can1`. Every `kubectl` in this plan passes `--context k3s-can1`.
- No secret value is ever printed, committed, passed on a command line, or written outside a `mktemp` file removed by `trap`.
- Bitwarden folder `can-1`; item name `<namespace>/<secret>`; notes are `KEY=value` lines; `rbw` runs as `rbw` if on PATH, else `nix run nixpkgs#rbw --`.
- Server-side apply field manager: `infra-secrets`.
- Fixtures and tests use invented values only.
- Commits: `arsfeld@gmail.com`; run `git commit` from the worktree with direnv loaded; verify each with `git show --stat`.
- No em dashes in any prose written by this plan.

## Review Focus

1. `rbw` locked, agent not running, or item missing: `infra/secrets apply` must exit non-zero before calling `kubectl`, never apply an empty Secret. Test in Task 1.
2. Values containing `=`, `#`, spaces, quotes or a trailing `\r`: split on the first `=` only, keep the rest byte-exact, strip only a trailing `\r`. Test in Task 1.
3. A key set by hand on a live Secret but absent from Bitwarden survives `apply`. Verified live in Task 2.
4. A SOPS-backed Secret disappearing when the new revision syncs. Untrack in Task 2, re-verify after cutover in Task 6.
5. Root app applied before the PR is on master: Applications point at paths that do not exist. Task 6 checks the paths on `origin/master` first.

---

### Task 0 (human): Bitwarden access

- [ ] **Step 1:** `rbw config set email <bitwarden email>` then `rbw login` and `rbw unlock`.
- [ ] **Step 2:** `bw login` (official CLI, `nix run nixpkgs#bitwarden-cli --`) against the same server, then `export BW_SESSION=$(bw unlock --raw)` before Task 2. `rbw` cannot write here: Vaultwarden 1.37.5 rejects ciphers without `encryptedFor`, which rbw 1.15.0 does not send (fixed on Vaultwarden master, unreleased as of 2026-12-07). `seed` creates the `can-1` folder.

### Task 1: `infra/secrets`

**Files:**
- Create: `infra/secrets` (bash, executable, `set -euo pipefail`)
- Create: `infra/test/secrets_test.sh`
- Create: `infra/test/fixtures/item.json` (an `rbw get --raw` document with invented values)

**Interfaces:**
- Produces: `infra/secrets seed | diff [ns/name...] | apply [ns/name...] | render < item.json`
  - `render`: reads one `rbw get --raw` JSON on stdin, prints a `v1 Secret` manifest (JSON) with `stringData`. Pure; used by tests and by `apply`.
  - `apply`: for each named item (default: every item in folder `can-1`), `render | kubectl apply --server-side --field-manager=infra-secrets --force-conflicts -f -`.
  - `diff`: per item, prints `<ns>/<name>: ok`, or the key names that are missing, extra, or differ (comparing sha256 of values, never values). Exit 1 if any differ.
  - `seed`: one-time; for each Secret in `SEED_SECRETS`, refuses if the item exists, else creates it from the live Secret as a Secure Note via `bw encode | bw create item` (body on stdin, never argv), creating folder `can-1` if absent.
- `SEED_SECRETS` (exact): `auth/oauth2-proxy cert-manager/cloudflare-api-token external-dns/cloudflare-api-token metadata-relay/metadata-relay-secrets monitoring/grafana-secrets nix-cache/niks3-db nix-cache/niks3-s3 nix-cache/niks3-signing nix-cache/niks3-token oauth2-proxy/oauth2-proxy-secrets plausible/plausible-secrets`

- [ ] **Step 1: Confirm the `rbw get --raw` shape** on any existing Secure Note: top-level `name`, `folder`, `notes`. (Done 2026-12-07: matches.)

- [ ] **Step 2: Write the failing tests** in `infra/test/secrets_test.sh` (plain bash, `assert_eq` helper, exits non-zero on first failure), each piping a fixture through `infra/secrets render`:
  - `render_basic`: item name `plausible/plausible-secrets`, notes `A=1\nB=two` → `.metadata.namespace=="plausible"`, `.metadata.name=="plausible-secrets"`, `.stringData=={"A":"1","B":"two"}`, `.type=="Opaque"`.
  - `render_value_with_equals_and_hash`: notes `URI=postgres://u:p@h/db?x=1#frag` → `.stringData.URI` is exactly `postgres://u:p@h/db?x=1#frag`.
  - `render_skips_blank_and_comment_lines`: notes `\n# note\nA=1\n` → `{"A":"1"}`.
  - `render_strips_crlf`: notes `A=1\r\nB=2\r\n` → `{"A":"1","B":"2"}`.
  - `render_rejects_duplicate_key`: `A=1\nA=2` → exit 1, stderr names `A`.
  - `render_rejects_bad_name`: item name `nonamespace` → exit 1.
  - `render_rejects_empty_notes`: notes `""` → exit 1.
  - `apply_fails_closed_when_rbw_fails`: with `RBW` set to a stub that exits 1 and `KUBECTL` set to a stub that records calls, `infra/secrets apply plausible/plausible-secrets` exits non-zero and the kubectl stub was never called.

- [ ] **Step 3:** Run `bash infra/test/secrets_test.sh`. Expected: FAIL (`infra/secrets` missing).

- [ ] **Step 4: Implement `infra/secrets`.** `RBW` and `KUBECTL` are overridable env vars (default: `rbw` or the nix fallback; `kubectl --context k3s-can1`). Parse notes with `jq` (`split("\n")`, first-`=` split via `index("=")`), so values never pass through the shell. `apply` renders all requested items into a `mktemp -d` first and only then calls `kubectl`, so one bad item aborts before any write. `seed` reads the live Secret with `kubectl get secret -o json | jq '.data | map_values(@base64d)'` and builds the body in the same temp dir.

- [ ] **Step 5:** Run `bash infra/test/secrets_test.sh`. Expected: all PASS.

- [ ] **Step 6: Commit** `infra/secrets infra/test/` as `feat(infra): rbw-backed secrets script for can-1`.

### Task 2: Seed Bitwarden and untrack the SOPS secrets (live)

**Interfaces:** Consumes `infra/secrets seed|diff` from Task 1.

- [ ] **Step 1:** `infra/secrets seed`. Expected: 11 items created; `rbw list --fields name,folder | grep -c $'\tcan-1$'` prints `11`.
- [ ] **Step 2:** `infra/secrets diff`. Expected: 11 lines ending `: ok`, exit 0.
- [ ] **Step 3: Protect** the three Secrets ArgoCD renders from SOPS, so a revision without them cannot prune them. Self-heal would re-add a removed tracking-id while the old repo still renders them, so mark them instead: `kubectl --context k3s-can1 -n <ns> annotate secret <name> argocd.argoproj.io/sync-options=Prune=false` for `auth/oauth2-proxy`, `cert-manager/cloudflare-api-token`, `external-dns/cloudflare-api-token`. ArgoCD reads this from the live object when deciding to prune, and the annotation belongs to kubectl's field manager, so ArgoCD's applies leave it alone.
- [ ] **Step 4:** Expected: after 5 minutes the annotation is still on all three, and the three apps are still Synced. In Task 6 Step 5, after cutover, remove the now-stale `tracking-id` from each (`annotate secret <name> argocd.argoproj.io/tracking-id-`) and leave `Prune=false` in place.
- [ ] **Step 5:** Prove hand-set keys survive: `kubectl -n plausible patch secret plausible-secrets --type merge -p '{"stringData":{"ZZ_PROBE":"x"}}'`, run `infra/secrets apply plausible/plausible-secrets`, check `ZZ_PROBE` is still present, then remove it with `kubectl patch ... --type json -p '[{"op":"remove","path":"/data/ZZ_PROBE"}]'`. Expected: `infra/secrets diff plausible/plausible-secrets` → `ok`.

### Task 3: Move the platform and the Applications into `infra/`

**Files:**
- Create: `infra/kubernetes/platform/{argocd,auth,cert-manager,external-dns,observability,system-upgrade}/` copied from `~/Code/argocd/manifests/<same>` at `origin/main`, except:
  - drop `argocd/ksops/`, the `ksops/repo-server-patch.yaml` patch entry, and the `kustomize.buildOptions` key from `argocd/config-patch.yaml`;
  - drop `auth/oauth2-proxy-secret.yaml`, `auth/secret-generator.yaml`, `cert-manager/cloudflare-secret.yaml`, `cert-manager/secret-generator.yaml`, `external-dns/cloudflare-secret.yaml`, `external-dns/secret-generator.yaml`, and each `generators:` block that named them.
- Create: `infra/argocd/apps/{argocd,auth,cert-manager,cert-manager-config,external-dns,headlamp,observability,system-upgrade,mydia-infra}.yaml` from `~/Code/argocd/apps/`, with every `repoURL: https://github.com/arsfeld/argocd.git` → `https://github.com/getmydia/mydia.git`, `targetRevision: HEAD` → `master`, `path: manifests/<x>` → `infra/kubernetes/platform/<x>`. Keep every syncPolicy, finalizer and option as is. In `mydia-infra.yaml` drop the stale "#1600" paragraph.
- Create: `infra/argocd/root.yaml`: Application `can-1`, namespace `argocd`, source `getmydia/mydia` `master` path `infra/argocd/apps`, `directory: {recurse: false}`, automated `prune: false`, `selfHeal: true`, `ServerSideApply=true`. No finalizer.
- Delete: `infra/kubernetes/cert-manager/` (dead copy of the issuers).

- [ ] **Step 1:** Copy and edit as above. `grep -rn -E 'sops|ksops|ENC\[|arsfeld/argocd' infra/` prints nothing.
- [ ] **Step 2: Build check.** For each platform dir with a `kustomization.yaml`: `kubectl kustomize infra/kubernetes/platform/<x> > /dev/null`. Expected: exit 0 with no `--enable-alpha-plugins`. `observability` is a plain directory source with no kustomization: check it with `kubectl --context k3s-can1 diff --server-side --field-manager=argocd-controller -f infra/kubernetes/platform/observability` in Step 3 instead.
- [ ] **Step 3: Live diff.** For each platform dir: `kubectl kustomize ... | kubectl --context k3s-can1 diff --server-side --field-manager=argocd-controller -f -`. Expected (filtering out `argocd.argoproj.io/tracking-id`, which only ArgoCD adds): no changes at all. The ksops fields do not show as removals because `kubectl`, `kubectl-replace` and `kubectl-patch` co-own them from the original hand setup, and server-side apply only drops a field no manager owns; Task 7 removes them by hand. (Checked 2026-12-07: empty for all six.) Paste anything else into the PR description and resolve it before continuing.
- [ ] **Step 4: Commit** as `feat(infra): move the can-1 platform and ArgoCD apps from arsfeld/argocd`.

### Task 4: Adopt Keel

**Files:**
- Create: `infra/argocd/apps/keel.yaml`: a Helm-chart Application (`https://charts.keel.sh`, chart `keel` `1.0.5`, release `keel`, values `basicauth.enabled: false`, `service: {enabled: true, type: ClusterIP}`, `image.tag: 0.20.0`), namespace `kube-system`, `prune: false`, `selfHeal: true`, `ServerSideApply=true`. Live Keel came from a hand-run `helm install` of that chart with the image bumped later, so a chart source reproduces it and lets Renovate see the version.

- [x] **Step 1:** `helm get values keel -n kube-system` for the installed values; `helm template keel keel/keel --version 1.0.5` with them plus `image.tag: 0.20.0`.
- [x] **Step 2:** `kubectl diff --server-side` of that render against can-1. Expected: empty. (Checked 2026-12-07: empty.)
- [ ] **Step 3: Commit** as `feat(infra): track Keel in git`.

### Task 5: Updates, runbook, and removal of `infra/deploy`

> As built (2026-12-07): Renovate reads `.github/renovate.json` from the repo (no `RENOVATE_CONFIG_FILE`); the dry run found cert-manager, Headlamp, Keel, ArgoCD and system-upgrade-controller. The App is `mydia-dependabot-fixup`, so the gate admits `app/mydia-dependabot-fixup` on `renovate/**` branches. Dependabot gained `platform/auth` and `platform/observability`; external-dns stays out (its pin). The host firewall (`public-guard.nft` and its systemd unit) moved into `infra/host/`, copied byte for byte from can-1. The README notes the hard-coded `149.56.129.39` record targets a rebuild must change.

**Files:**
- Create: `.github/renovate.json`: `enabledManagers: ["argocd","custom.regex"]`, `includePaths: ["infra/**"]`, the two regex managers from `~/Code/argocd/renovate.json` with paths rewritten to `infra/kubernetes/platform/{argocd,system-upgrade}/kustomization.yaml`, `labels: ["renovate","infra"]`, `minimumReleaseAge: "3 days"`, a rule adding label `automerge` to `patch`/`digest` updates, and the external-dns `enabled: false` rule copied with its description. No `automerge: true`.
- Create: `.github/workflows/infra-renovate.yml`: `schedule: cron "17 5 * * 1"` plus `workflow_dispatch`; mints a token with `actions/create-github-app-token@v3` from `DEPENDABOT_APP_CLIENT_ID`/`DEPENDABOT_APP_PRIVATE_KEY` with `permission-contents: write`, `permission-pull-requests: write`; runs `renovatebot/github-action@v48.0.2` with that token, `RENOVATE_REPOSITORIES: getmydia/mydia`, `RENOVATE_ONBOARDING: "false"`, `RENOVATE_REQUIRE_CONFIG: required`, `RENOVATE_CONFIG_FILE: .github/renovate.json`.
- Modify: `.github/workflows/dependabot-auto-merge.yml`: also admit PRs whose author is the app's bot account (the same app as Dependabot's token; slug resolved in Step 3), that carry label `automerge`, and whose changed files are all under `infra/`. Everything else about the gate is unchanged.
- Modify: `.github/dependabot.yml` docker entry: add `/infra/kubernetes/platform/{auth,external-dns,observability}`; leave the existing comment's exclusions accurate.
- Delete: `infra/deploy`, `infra/config.yaml.example`, `infra/ovh.conf.example`.
- Modify: `infra/README.md` (rewrite): layout table; secrets (`rbw` setup, `infra/secrets diff|apply`, adding a secret, the SSA field-manager rule); bootstrap from nothing (install k3s from the v1.36 channel, `kubectl apply -k infra/kubernetes/platform/argocd`, `kubectl apply -f infra/argocd/root.yaml`, `infra/secrets apply`, then the public-guard nftables file, which stays on the host); updates (Dependabot, Renovate, system-upgrade-controller, Keel for metadata-relay); the `prune: false` note for the mydia apps.
- Modify: every other file that mentions `infra/deploy` (`infra/kubernetes/apps/iroh-relay/README.md`, `infra/kubernetes/apps/monitoring/kustomization.yaml`, `metadata-relay/README.md`, `infra/kubernetes/apps/metadata-relay/README.md`) to point at `infra/secrets` or the runbook.

- [ ] **Step 1:** Make the changes. `grep -rn 'infra/deploy' --exclude-dir=node_modules --exclude-dir=design .` prints nothing.
- [ ] **Step 2:** `nix run nixpkgs#renovate -- --platform=local --dry-run=lookup` with `RENOVATE_CONFIG_FILE=.github/renovate.json` lists exactly cert-manager, headlamp, argo-cd and system-upgrade-controller as dependencies (and nothing outside `infra/`).
- [ ] **Step 3:** After merge (Task 6), `gh workflow run infra-renovate.yml`, then `gh pr list --label renovate --json author` gives the bot login; if it differs from what the gate admits, fix the gate in a follow-up commit on master via PR.
- [ ] **Step 4: Commit** as `feat(infra): Renovate for can-1 charts, runbook replaces infra/deploy`.

### Task 6: PR, merge, cutover

- [ ] **Step 1:** `get_risk` with `changed_files` from `git diff --name-only origin/master...`; address `missing_cochanges`.
- [ ] **Step 2:** Push `HEAD:worktree-infra-merge-argocd`, open the PR (not draft) with the Task 3 Step 3 diff summary. Babysit CI and CodeRabbit. The user merges by hand.
- [ ] **Step 3:** `git fetch origin && git ls-tree --name-only origin/master infra/argocd/apps/ infra/kubernetes/platform/` lists every file from Tasks 3 and 4.
- [ ] **Step 4: Cutover.** `kubectl --context k3s-can1 apply -f infra/argocd/root.yaml`.
- [ ] **Step 5:** Within 5 minutes: `kubectl -n argocd get applications` shows `can-1`, `keel` and the 13 existing apps all Synced/Healthy; `kubectl -n argocd get application <each> -o jsonpath='{.spec.source.repoURL}'` is `https://github.com/getmydia/mydia.git` for all but the two Helm-chart apps. `argocd-repo-server` still has its `install-ksops` initContainer (see Task 3 Step 3); Task 7 removes it.
- [ ] **Step 6:** `infra/secrets diff` → 11 × `ok`. `kubectl get certificate -A` all Ready. `curl -sfo /dev/null -w '%{http_code}\n'` on `https://relay.mydia.dev/health`, `https://grafana.mydia.dev`, `https://cache.mydia.dev/nix-cache-info` returns 200 (grafana may 302 to sign-in).

### Task 7: Retire `arsfeld/argocd` (ask the user before each step; all are outward-facing)

- [ ] **Step 1: Remove ksops by hand, before deleting `age-key`.** Deleting the Secret first leaves the next repo-server pod stuck in ContainerCreating on its `age-key` volume, which halts every sync. JSON-patch `deploy/argocd-repo-server` to remove the `install-ksops` initContainer, the `custom-tools` and `age-key` volumes, their two mounts on the `argocd-repo-server` container, and the `SOPS_AGE_KEY_FILE`, `XDG_CONFIG_HOME` and `PATH` env entries the ksops patch added (resolve each index from the live object first); remove `kustomize.buildOptions` from `cm/argocd-cm`. Expected: repo-server rolls out Ready, `kubectl -n argocd get applications` all Synced, and `kubectl diff` of `infra/kubernetes/platform/argocd` stays empty.
- [ ] **Step 2:** Delete the now-unused secrets: `argocd/age-key`, and `argocd/argocd-repo-creds` and `argocd/github-creds` after confirming their `url` key names only `arsfeld/argocd` (print the url, never the password).
- [ ] **Step 3:** In `~/Code/argocd`, replace `README.md` with a pointer to `getmydia/mydia` `infra/`, commit, push, then `gh repo archive arsfeld/argocd`.
- [ ] **Step 4:** Update memory `reference_can1_auto_updates` (Renovate and system-upgrade now live in mydia) and `reference_relay_deploys_only_on_tag_manifest_stale` (no `infra/deploy`).

### Task 8: Follow-up PR, after cutover (pre-existing defects in the moved manifests)

CodeRabbit found these on #1616. Each predates the move, so they wait until the cutover has proven to be a no-op:

- `platform/observability/victoria-metrics.yaml`: `strategy: Recreate`, because a rolling update deadlocks on the exclusive `/data` lock. The live `rollingUpdate` block is an API-server default that no field manager owns, so server-side apply rejects `type: Recreate` while it is there (checked 2026-12-07 with `--dry-run=server`). Ship it with a one-time `kubectl -n monitoring patch deploy victoria-metrics --type json -p '[{"op":"remove","path":"/spec/strategy/rollingUpdate"},{"op":"replace","path":"/spec/strategy/type","value":"Recreate"}]'`.
- `platform/observability/vmagent.yaml`: `-promscrape.configCheckInterval=30s`, so a ConfigMap-only change takes effect.
- `platform/observability/kube-state-metrics.yaml`: either restrict `--resources` to the collectors the ClusterRole covers, or grant the rest.
- `platform/argocd/ingress.yaml` and `platform/auth/traefik-middleware.yaml`: send a 401 from ForwardAuth to `/oauth2/start`, so `/argocd` without a session lands on sign-in instead of a bare "Unauthorized".
- `platform/auth/landing-page.yaml`: the Grafana link should point at `https://grafana.mydia.dev/`.

Left as is: an element removed from `mydia-infra`'s list deletes its Application and leaves the workloads running. That matches the `prune: false` stance (live objects outlive their manifests until a human deletes them), so `applicationsSync: create-update` is not added.
