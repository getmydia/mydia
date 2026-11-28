# VPN Split Routing Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let operators send chosen categories of Mydia's own HTTP traffic through either an external proxy or the built-in VPN, run the VPN without the built-in torrent client, and let rqbit download directly while the VPN is up (issue #1543).

**Architecture:** Requests carry an egress category in Req's private map, and `Mydia.Net.ProxyAdapter` routes on category, then bypass, then target. The VPN moves out of `Mydia.Downloads.BuiltIn` into `Mydia.Vpn`, with its own config section, supervisor and status. Gluetun's built-in HTTP proxy on `127.0.0.1:8888`, made DNS-safe by patch 0003, serves as the VPN target. rqbit goes direct by pointing `SPLIT_TUNNEL_GID` at a new `mydia-vpn` group.

**Tech Stack:** Elixir/Phoenix LiveView, Req 0.7.5 + Finch, Ecto (SQLite and PostgreSQL), POSIX sh (`docker/vpn-preflight.sh`), Go (gluetun v3.41.3 patch series), Alpine Dockerfile.

**Spec:** `design/specs/2026-11-28-vpn-split-routing-design.md`

## Global Constraints

- Env variables `MYDIA_VPN_SERVICE_PROVIDER` and `MYDIA_VPN_*` keep their names and meaning.
- New env: `MYDIA_TORRENT_THROUGH_VPN` (default `true`), `MYDIA_PROXY_TARGET` (`url` | `vpn`, default `url`), `MYDIA_PROXY_INDEXERS`, `MYDIA_PROXY_METADATA`, `MYDIA_PROXY_OTHER` (each default `true`).
- Gluetun proxy address: `127.0.0.1:8888`. Reserved gluetun vars added: `HTTPPROXY=on`, `HTTPPROXY_LISTENING_ADDRESS=127.0.0.1:8888`, `HTTPPROXY_STEALTH=on`.
- Groups: `mydia-torrent` (gid 65530, existing) and `mydia-vpn` (gid 65531, new). `TUNNEL_TORRENTS=1` or unset selects `mydia-torrent`, `0` selects `mydia-vpn`.
- With `target: vpn`, a request never goes direct when the VPN is down or the proxy leak check has not passed.
- Migrations: `:text` never `:string`; portable SQL for both adapters; a real timestamp, checked against every remote branch (AGENTS.md, Git Guidelines).
- No em dashes in docs, copy or comments. No real movie or TV titles in tests.
- Commit inside the devenv environment (`git commit -F <msgfile>` with direnv loaded); verify each with `git show --stat`.
- Run `./dev mix precommit` before the final push.

## Review Focus

- A redirect from a proxied indexer host to a CDN keeps the `:indexers` category and is proxied again, not sent direct. Owned by Task 3.
- With `target: vpn`, the VPN healthy and then the tunnel dropping mid-session, the next indexer search fails with the VPN reason within one poll interval (10s) instead of hanging on a dead proxy. Owned by Task 5.
- An install whose DB holds `built_in_torrent.vpn_provider` and friends boots after upgrade with the VPN still configured and the same provider. Owned by Task 1.
- Turning the VPN off while `proxy.target` is `vpn` fails closed on proxied categories with `:vpn_target_without_vpn`, and does not silently route direct. Owned by Task 2.
- With `through_vpn: false`, a VPN outage does not stop rqbit, and the engine never binds to the tunnel address. Owned by Task 6.

---

### Task 1: `vpn` config section and the key migration

**Files:**
- Create: `lib/mydia/config/schema/vpn.ex`, `lib/mydia/config/env/vpn_env.ex`, `priv/repo/migrations/<timestamp>_move_vpn_config_settings.exs`
- Modify: `lib/mydia/config/schema/built_in_torrent.ex` (drop every `vpn_*` field and its `@env_vars` entry; add `through_vpn`), `lib/mydia/config/env/built_in_torrent_env.ex`, `lib/mydia/config/schema.ex` (lines 67-68, 322-323, 490-491, 886-887: add `vpn`), `lib/mydia/config/loader.ex:269-270` (add `vpn: Mydia.Config.Env.VpnEnv.load()`), `lib/mydia/settings/config_setting.ex:68` (add `:vpn` to `@categories`)
- Test: `test/mydia/config/schema/vpn_test.exs`, `test/mydia/config/env/vpn_env_test.exs`, `test/mydia/repo/migrations/move_vpn_config_settings_test.exs`, `test/mydia/config/loader_test.exs`

**Interfaces:**
- Produces: `Mydia.Config.Schema.Vpn` with fields `enabled` (boolean, default false), `provider`, `type`, `openvpn_user`, `openvpn_password` (redact), `wireguard_private_key` (redact), `wireguard_addresses`, `server_countries`, `server_regions`, `server_cities`, `server_hostnames`, `port_forwarding` (boolean, default false); `Vpn.env_vars/0 :: [{atom(), String.t()}]` with the exact names now in `BuiltInTorrent.@env_vars` (`enabled` and `provider` both from `MYDIA_VPN_SERVICE_PROVIDER`); `Vpn.changeset/2` carrying the validation the `vpn_*` fields have today. `BuiltInTorrent.through_vpn` (boolean, default true) from `MYDIA_TORRENT_THROUGH_VPN`. `config.vpn` on `%Mydia.Config.Schema{}`.

- [ ] **Step 1: Write failing tests.** `vpn_test.exs`: the changeset accepts each moved field and rejects what `BuiltInTorrent` rejected for it (copy those cases from `test/mydia/config/schema/built_in_torrent_test.exs` with the prefix dropped). `vpn_env_test.exs`: `VpnEnv.load(getenv)` with `MYDIA_VPN_SERVICE_PROVIDER=protonvpn` returns `%{enabled: true, provider: "protonvpn"}`, and blank values are omitted. `built_in_torrent_env` test: `MYDIA_TORRENT_THROUGH_VPN=false` gives `through_vpn: false`. Loader test: a YAML file with `built_in_torrent: {vpn_provider: x}` loads, ignores the key, and logs a warning containing `built_in_torrent.vpn_provider` and `vpn.provider`.
- [ ] **Step 2: Migration test.** Insert rows `built_in_torrent.vpn_provider = "mullvad"`, `built_in_torrent.vpn_enabled = "true"`, `built_in_torrent.listen_port = "51413"`. After `up`: keys `vpn.provider` and `vpn.enabled` with category `"vpn"`, and `built_in_torrent.listen_port` untouched. After `down`, the original keys are restored. Run on SQLite and PostgreSQL (see `test/README.md` for the Postgres run).
- [ ] **Step 3: Run the tests.** `./dev mix test test/mydia/config test/mydia/repo/migrations/move_vpn_config_settings_test.exs`. Expected: FAIL, modules undefined.
- [ ] **Step 4: Implement.** The migration is portable SQL: `UPDATE config_settings SET key = 'vpn.' || substr(key, 22), category = 'vpn' WHERE key LIKE 'built_in_torrent.vpn\_%' ESCAPE '\'`, and `down` reverses it with `substr(key, 5)`. The moved-key warning lives in the loader's YAML read; it lists each `built_in_torrent.vpn_*` key found. Keep everything downstream working until Tasks 5 and 8 move it:
  - `BuiltIn.Config.from_runtime/4` takes the `vpn` section as a new `:vpn` option (`%Schema.Vpn{}`, default `%Schema.Vpn{}`). `vpn_section` holds that struct, `vpn?` reads `vpn.enabled`, and `BuiltIn.Manager.build_config/2` passes `runtime.vpn`.
  - `VpnSettings.@fields` keys drop the `vpn_` prefix.
  - `BuiltIn.Settings` keeps its form field names (`vpn_provider` and so on) but saves them as `vpn.<field>` rows with category `:vpn`. `sources/1` and `secret_saved?/1` read those keys, so the existing built-in VPN form and its LiveView tests pass unchanged.
- [ ] **Step 5: Run the tests.** Same command plus `./dev mix test test/mydia/downloads/built_in`. Expected: PASS.
- [ ] **Step 6: Commit.** `feat(config): move VPN settings to their own section (#1543)`

### Task 2: proxy target and category settings

**Files:**
- Modify: `lib/mydia/config/schema/proxy.ex`, `lib/mydia/config/env/proxy_env.ex`, `lib/mydia/config/schema.ex` (cross-section validation), `lib/mydia/net/proxy.ex` (struct fields, `effective/2`, `refresh/2`)
- Test: `test/mydia/config/schema/proxy_test.exs`, `test/mydia/net/proxy_test.exs`

**Interfaces:**
- Produces: `Mydia.Config.Schema.Proxy` gains `target` (`Ecto.Enum, values: [:url, :vpn], default: :url`), `indexers`, `metadata`, `other` (boolean, default true). `%Mydia.Net.Proxy{}` gains `target: :url | :vpn` and `categories: MapSet.t(:indexers | :metadata | :other)` (the enabled ones). `Mydia.Net.Proxy.effective/2` now returns `{:ok, %Proxy{}}` when `target: :vpn` even without a URL (with `proxy: {:http, "127.0.0.1", 8888, []}`, `display_url: "Built-in VPN"`, `endpoint: "127.0.0.1:8888"`), and `{:error, "proxy target is the built-in VPN but the VPN is not configured"}` (reason `:vpn_target_without_vpn`) when the `vpn` section is not enabled. `effective/2` takes the whole `%Mydia.Config.Schema{}` instead of the `proxy` section, so it can see `vpn.enabled`.

- [ ] **Step 1: Write failing tests.**
  - `effective(%Schema{proxy: %Proxy{target: :vpn}, vpn: %Vpn{enabled: true}}, getenv)` → `{:ok, %{target: :vpn, endpoint: "127.0.0.1:8888"}}`.
  - With `vpn.enabled: false` → `{:error, msg}` with `msg =~ "not configured"`.
  - `indexers: false` → `categories == MapSet.new([:metadata, :other])`.
  - The defaults with only `url` set: all three categories, `target: :url`.
  - Env: `MYDIA_PROXY_TARGET=vpn`, `MYDIA_PROXY_INDEXERS=false`.
- [ ] **Step 2: Run** `./dev mix test test/mydia/net/proxy_test.exs test/mydia/config/schema/proxy_test.exs`. Expected: FAIL.
- [ ] **Step 3: Implement** the fields and `effective/2`. Update its two callers (`refresh/2`, and the settings test button in `lib/mydia_web/live/admin_settings_live/index.ex:270`).
- [ ] **Step 4: Run** the same tests. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(net): proxy target and category toggles (#1543)`

### Task 3: egress categories and routing

**Files:**
- Create: `lib/mydia/net/egress.ex`, `lib/mydia/net/proxy/vpn_unavailable.ex`
- Modify: `lib/mydia/net/proxy.ex` (`route/2` → `route/3`, `describe_error/3`), `lib/mydia/net/proxy_adapter.ex`
- Test: `test/mydia/net/egress_test.exs`, `test/mydia/net/proxy_test.exs`, `test/mydia/net/proxy_adapter_test.exs`

**Interfaces:**
- Consumes: Task 2's `%Proxy{target, categories}`.
- Produces:
  - `Mydia.Net.Egress.tag(Req.Request.t(), category) :: Req.Request.t()`
  - `Mydia.Net.Egress.new(category, keyword()) :: Req.Request.t()` (`Req.new/1` plus tag, for one-shot callers)
  - `Mydia.Net.Egress.category(Req.Request.t()) :: category` (defaults to `:other`)
  - with `@type category :: :indexers | :metadata | :other | :direct`, stored under the private key `:mydia_egress`.
  - `Mydia.Net.Proxy.route(host, category, config) :: :direct | {:proxy, keyword()} | {:error, Exception.t()}`.
  - `%Mydia.Net.Proxy.VpnUnavailableError{reason: term()}`, an exception.
  - The VPN target is usable only when `Mydia.Vpn.proxy_ready?/0` (Task 5) is true. Until Task 5 lands, read it through `Application.get_env(:mydia, :vpn_proxy_ready_fun, fn -> false end)` so tests can inject it. Task 5 replaces that with the real call.

- [ ] **Step 1: Write failing tests.**
  - `route("idx.example", :direct, cfg)` → `:direct`.
  - `:indexers` with `indexers` off → `:direct`.
  - A bypassed host → `:direct`.
  - `target: :vpn` with ready false → `{:error, %VpnUnavailableError{reason: :vpn_down}}`; with ready true → `{:proxy, proxy: {:http, "127.0.0.1", 8888, []}, ...}`.
  - Adapter: a request tagged `:indexers` that 302s to another host is proxied on both hops (Bypass as the proxy, recording CONNECT targets).
  - Adapter: with the VPN not ready, `Req.get` returns `{:error, %VpnUnavailableError{}}`, and the Bypass proxy sees zero connections.
  - `describe_error(%VpnUnavailableError{reason: :vpn_down}, "idx.example")` =~ `"Built-in VPN is not connected"`.
  - All existing proxy tests keep passing.
- [ ] **Step 2: Run** `./dev mix test test/mydia/net`. Expected: FAIL.
- [ ] **Step 3: Implement.** In `ProxyAdapter.run/1`, an `{:error, exc}` route returns `{request, exc}` without calling `Req.Finch.run/1`. Redirect hops keep the category because private data survives on the request Req rebuilds for the redirect. Assert that in the test rather than assuming it.
- [ ] **Step 4: Run** `./dev mix test test/mydia/net`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(net): route outbound requests by egress category (#1543)`

### Task 4: tag every call site

**Files:**
- Modify: each file listed under "Classification" below.
- Create: `test/mydia/net/egress_coverage_test.exs`

**Interfaces:**
- Consumes: `Mydia.Net.Egress.tag/2`, `new/2` (Task 3).

**Classification** (a file not listed defaults to `:other` and must be added to the test's `other` list explicitly):
- `:indexers`: `lib/mydia/indexers/adapter/{jackett,newznab,prowlarr}.ex`, `lib/mydia/indexers/adapter/prowlarr/terms.ex`, `lib/mydia/indexers/cardigann_search_engine.ex`, `lib/mydia/indexers/cardigann_health_check.ex`, `lib/mydia/indexers/cardigann/live_check.ex`, `lib/mydia/indexers/cardigann/login/http.ex`, `lib/mydia/indexers/cardigann/wasm/delivery.ex`, the Cardigann WASM host HTTP (`lib/mydia/indexers/cardigann/wasm/host_http.ex`), `lib/mydia/indexers/definition_sync.ex`, `lib/mydia/indexers/flaresolverr.ex`, `lib/mydia/indexers/search_stats/network.ex`, `lib/mydia/downloads/torrent_fetch.ex`, `lib/mydia/downloads/torrent_hash.ex`.
- `:metadata`: `lib/mydia/metadata/provider/http.ex`, `lib/mydia/subtitles/client/metadata_relay.ex`, `lib/mydia/subtitles/provider/{gestdown,open_subtitles,relay,sub_dl}.ex`.
- `:direct`: `lib/mydia/downloads/client/{http,nzbget,blackhole}.ex`, `lib/mydia/media_server/client/jellyfin.ex`, `lib/mydia/storage/s3.ex`, `lib/mydia/storage/s3/{multipart,request}.ex`, `lib/mydia/remote_access.ex`, `lib/mydia/remote_access/direct_urls.ex`, `lib/mydia/p2p/relay_list.ex`, `lib/mydia/downloads/built_in/gluetun_client.ex`, `lib/mydia/downloads/built_in/leak_check.ex`.
- `:other` (explicit list): `lib/mydia/crash_reporter/sender.ex`, `lib/mydia/feedback/sender.ex`, `lib/mydia/update_check.ex`, `lib/mydia/import_lists/provider/custom_url.ex`, `lib/mydia/downloads/client/debrid.ex`, `lib/mydia/downloads/client/debrid/**`, `lib/mydia/settings/quality_profiles.ex`, `lib/mydia/plugins/net/gate.ex`, `lib/mydia/net/proxy.ex`, `lib/mydia/indexers/cardigann/bench/**`.

- [ ] **Step 1: Write the failing coverage test.** It scans `lib/**/*.ex` for `Req.` calls (`~r/\bReq\.(new|get|post|put|patch|delete|head|request|run)!?\(/`) and asserts each file is either in the `other` list above or contains `Egress.`. Its failure message names the file and says to classify it.
- [ ] **Step 2: Run** `./dev mix test test/mydia/net/egress_coverage_test.exs`. Expected: FAIL, listing the unclassified files.
- [ ] **Step 3: Tag** each file at the point where it builds its request (one `Egress.tag/2` on the `Req.new` pipeline, or `Egress.new/2` for one-shot calls). Keep existing options intact.
- [ ] **Step 4: Run** the coverage test, `./dev mix test test/mydia/indexers test/mydia/downloads test/mydia/metadata test/mydia/subtitles`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(net): tag outbound requests with their egress category (#1543)`

### Task 5: `Mydia.Vpn`, independent of the built-in client

**Files:**
- Move (`git mv`, renaming the modules): `lib/mydia/downloads/built_in/{vpn,leak_check,gluetun_client,preflight,vpn_settings,vpn_providers}.ex` → `lib/mydia/vpn/{gate,leak_check,gluetun_client,preflight,settings_file,providers}.ex` (`Mydia.Vpn.Gate`, `Mydia.Vpn.LeakCheck`, and so on), with their tests under `test/mydia/vpn/`.
- Create: `lib/mydia/vpn.ex` (public API), `lib/mydia/vpn/config.ex`, `lib/mydia/vpn/status.ex`, `lib/mydia/vpn/manager.ex`, `lib/mydia/vpn/supervisor.ex`
- Modify: `lib/mydia/application.ex` (start `Mydia.Vpn.Manager` and its `DynamicSupervisor` `Mydia.Vpn.Instances`), `lib/mydia/downloads/built_in/{config,manager,supervisor,status}.ex` (remove VPN parts), `lib/mydia/net/proxy.ex` (replace the Task 3 stopgap with `Mydia.Vpn.proxy_ready?/0`)
- Test: `test/mydia/vpn/*_test.exs`

**Interfaces:**
- Consumes: `config.vpn`, `config.built_in_torrent.through_vpn` (Task 1).
- Produces:
  - `Mydia.Vpn.Config.from_runtime(%Schema.Vpn{}, through_vpn :: boolean(), env :: map()) :: %Mydia.Vpn.Config{}`, holding what `BuiltIn.Config` holds today for the VPN: `enabled?`, `provider`, `type`, `section`, `interface`, `env_vpn_names`, `gluetun_dir` (default `"/config/gluetun"`), `tunnel_torrents?`, `port` (the static listen port, from `built_in_torrent.listen_port`), `warnings`. The `@reserved` list moves here and gains `HTTPPROXY HTTPPROXY_LISTENING_ADDRESS HTTPPROXY_STEALTH`.
  - `Mydia.Vpn.Status`: an Agent like `BuiltIn.Status` with parts `vpn` (`:off | :connecting | {:up, %{provider, public_ip, tunnel_ip}} | {:down, reason}`), `port` (as today), `leak` (`%{torrent: :ok | :skipped | {:error, r}, proxy: :ok | {:error, r}}`) and `warnings`. Topic `"vpn:status"`, message `{:vpn_status, %Mydia.Vpn.Status{}}`.
  - `Mydia.Vpn.proxy_ready?() :: boolean()`: true only while `vpn` is `{:up, _}` and `leak.proxy == :ok`. It reads a `:persistent_term` the gate writes on each change, so the adapter pays no process call per request.
  - `Mydia.Vpn.status() :: %Mydia.Vpn.Status{} | nil` and `Mydia.Vpn.config() :: %Mydia.Vpn.Config{} | nil`.
  - `Mydia.Vpn.LeakCheck.run(opts)` gains `:sides` (`[:proxy]` or `[:torrent, :proxy]`). The proxy side fetches the relay `/ip` with `Req` using `connect_options: [proxy: {:http, "127.0.0.1", 8888, []}]`, tagged `:direct` so routing leaves it alone. It must equal the expected IP and differ from Mydia's direct IP. It returns `%{torrent: ..., proxy: ...}`.
  - The gate no longer calls the engine. The engine subscribes in Task 6.

- [ ] **Step 1: Move the modules and their tests** with `git mv`, rename the modules, and fix aliases. Run `./dev mix test test/mydia/vpn test/mydia/downloads/built_in`. Expected: PASS (pure move).
- [ ] **Step 2: Commit.** `refactor(vpn): move the VPN modules to Mydia.Vpn (#1543)`
- [ ] **Step 3: Write failing tests.**
  - `Mydia.Vpn.Manager` with `built_in_torrent.enabled: false` and `vpn.enabled: true` starts a `Mydia.Vpn.Supervisor` tree and writes `settings.env`. `SettingsFile.render/2` for `tunnel_torrents?: false` contains `TUNNEL_TORRENTS=0`, and for `true` contains `TUNNEL_TORRENTS=1`.
  - The gate against a Bypass gluetun reaching `running` with `leak_check` returning `%{torrent: :skipped, proxy: :ok}` sets `proxy_ready?()` to true, and to false on the next poll reporting `stopped`.
  - `LeakCheck.run(sides: [:proxy], ...)` where the proxied IP equals the direct IP → `%{proxy: {:error, :proxy_leak_detected}}`.
  - With `sides: [:torrent, :proxy]`, a failed torrent side does not mark the proxy side failed.
  - A config reload changing only `vpn.provider` replaces the tree. A reload changing only `built_in_torrent.download_path` does not.
- [ ] **Step 4: Run** `./dev mix test test/mydia/vpn`. Expected: FAIL.
- [ ] **Step 5: Implement** `Mydia.Vpn.Manager` modelled on `BuiltIn.Manager`: same reload subscription, `restart_key`, settings write, expected-hash gate and retry schedule, but without credentials or the API port. Remove the VPN fields, the `Vpn` child and the settings write from the `BuiltIn` modules. `BuiltIn.Status` keeps `engine`, `disk` and `warnings`. Move the VPN `describe/1` clauses to `Mydia.Vpn.Status.describe/1` and add copy for `:proxy_leak_detected` ("Proxy leak check failed; requests that use the built-in VPN are refused") and `:vpn_target_without_vpn` ("Proxy target is the built-in VPN but the VPN is not configured").
- [ ] **Step 6: Point consumers at the right status.** `lib/mydia/health/alerts.ex`, `lib/mydia/health/alerts/observations.ex`, `lib/mydia_web/controllers/api/config_controller.ex`, and `ClientHealth` read `Mydia.Vpn.Status` for VPN reasons. Update their tests.
- [ ] **Step 7: Run** `./dev mix test test/mydia/vpn test/mydia/downloads test/mydia/health test/mydia/net test/mydia_web/controllers`. Expected: PASS.
- [ ] **Step 8: Commit.** `feat(vpn): run the VPN independently of the built-in client (#1543)`

### Task 6: engine gating follows `through_vpn`

**Files:**
- Create: `lib/mydia/downloads/built_in/vpn_gate.ex`
- Modify: `lib/mydia/downloads/built_in/supervisor.ex`, `lib/mydia/downloads/built_in/config.ex` (`tunnel?` field), `lib/mydia/downloads/built_in/engine.ex` (only if the start arguments change)
- Test: `test/mydia/downloads/built_in/vpn_gate_test.exs`, `test/mydia/downloads/built_in/supervisor_test.exs`

**Interfaces:**
- Consumes: `Mydia.Vpn.Status` topic and struct (Task 5), `Engine.start_engine/3`, `Engine.stop_engine/2`.
- Produces: `BuiltIn.Config.tunnel?` = `Mydia.Vpn.Config.enabled? and through_vpn`. `BuiltIn.VpnGate` is started by `BuiltIn.Supervisor.children/2` only when `tunnel?`. On each `{:vpn_status, s}` it starts the engine with `(port, tunnel_ip)` when `s.vpn` is `{:up, _}` and `s.leak.torrent == :ok`, and otherwise stops it with the status's reason. The engine's `autostart` is `not config.tunnel?`.

- [ ] **Step 1: Write failing tests.**
  - The gate given a status `{:up, %{tunnel_ip: "10.2.0.2"}}` with `leak.torrent: :ok` and port `{:forwarded, 41000}` calls `start_engine(41000, "10.2.0.2")`. Given `{:down, :vpn_down}` it calls `stop_engine(:vpn_down)`.
  - `children/2` with `tunnel?: false` contains no `VpnGate`, and the engine autostarts.
  - With `tunnel?: false`, broadcasting `{:down, :vpn_down}` leaves the engine running.
- [ ] **Step 2: Run** `./dev mix test test/mydia/downloads/built_in`. Expected: FAIL.
- [ ] **Step 3: Implement.** The gate reads `Mydia.Vpn.status/0` once at init (a status broadcast before it subscribed is otherwise lost), then subscribes.
- [ ] **Step 4: Run** the same command. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(built-in): gate the engine on the VPN only when torrents are tunneled (#1543)`

### Task 7: root side, image and gluetun patch 0003

**Files:**
- Modify: `docker/vpn-preflight.sh`, `Dockerfile:490-500`, `vendor/gluetun/README.md`
- Create: `vendor/gluetun/patches/0003-httpproxy-tunneled-dns.patch`
- Test: `test/mydia/downloads/built_in/vpn_preflight_script_test.exs` (move to `test/mydia/vpn/` with Task 5's other tests if not already moved)

**Interfaces:**
- Consumes: `TUNNEL_TORRENTS` in `settings.env` (Task 5).

- [ ] **Step 1: Write failing script tests.**
  - With `MYDIA_TORRENT_ENABLED=false` and a settings file enabling the VPN, the script starts gluetun (stub binary records its env).
  - `TUNNEL_TORRENTS=0` → the stub sees `SPLIT_TUNNEL_GID=65531`; `TUNNEL_TORRENTS=1` or absent → `65530`.
  - `MYDIA_TORRENT_THROUGH_VPN=false` in the container env wins over the file's `1`.
  - The stub's env contains `HTTPPROXY=on`, `HTTPPROXY_LISTENING_ADDRESS=127.0.0.1:8888` and `HTTPPROXY_STEALTH=on`, and a user `MYDIA_VPN_HTTPPROXY=off` does not override them.
  - A missing `mydia-vpn` group, or one sharing mydia's gid, is reported like `mydia-torrent` is today.
- [ ] **Step 2: Run** `./dev mix test test/mydia/vpn/vpn_preflight_script_test.exs`. Expected: FAIL.
- [ ] **Step 3: Implement the script changes.**
  - Remove the `MYDIA_TORRENT_ENABLED` skip at lines 474-476.
  - Add `TUNNEL_TORRENTS` to the allowlist and select the gid from it.
  - Add the reserved variables after the user's.
  - Extend the group checks at lines 509-526 to `mydia-vpn`.
  - `Dockerfile`: `addgroup -g 65531 mydia-vpn` next to `mydia-torrent`.
- [ ] **Step 4: Run** the script tests. Expected: PASS.
- [ ] **Step 5: Write patch 0003** against `v3.41.3`. When `SPLIT_TUNNEL_GID` is set, the dialers in `internal/httpproxy/https.go` and the transport in `internal/httpproxy/http.go` use `&net.Resolver{PreferGo: true, Dial: func(ctx, _, _) { return (&net.Dialer{}).DialContext(ctx, "udp", "127.0.0.1:53") }}`. Add a Go test in `internal/httpproxy` asserting the handler's dialer has that resolver in split mode and the zero resolver otherwise. Verify the series applies and tests pass:
  ```bash
  git clone --depth 1 -b v3.41.3 https://github.com/qdm12/gluetun /tmp/<unique>/gluetun && cd $_ && git apply <worktree>/vendor/gluetun/patches/*.patch && go test ./internal/httpproxy/... ./internal/splittunnel/...
  ```
  Expected: `ok` for both packages.
- [ ] **Step 6: Document.** In `vendor/gluetun/README.md`, add a "Patch 0003" section (why: the zero `net.Dialer` resolves via `resolv.conf`, which split mode leaves on Docker's DNS, and uid 0's port-53 traffic is exempt from the redirect). Also add the manual smoke test from the spec's Testing section: proxied IP equals the VPN's, rqbit's equals the host's, `tcpdump -i eth0 port 53` shows no query for the indexer host, and with the tunnel deleted indexer searches fail with the VPN reason.
- [ ] **Step 7: Build the image** (`docker build .` or the repo's image build target) to prove the patch and group apply. Expected: build succeeds.
- [ ] **Step 8: Commit.** `feat(vpn): tunneled gluetun HTTP proxy and per-setting split group (#1543)`

### Task 8: admin UI

**Files:**
- Create: `lib/mydia_web/live/admin_settings_live/vpn_settings.ex`, `lib/mydia_web/live/admin_settings_live/vpn_components.ex` (the VPN form and status, moved from `admin_download_clients_live/built_in_form_components.ex` and `built_in_events.ex`)
- Modify: `lib/mydia_web/live/admin_settings_live/{index.ex,index.html.heex,proxy_settings.ex,proxy_components.ex}`, `lib/mydia_web/live/admin_download_clients_live/{built_in_components.ex,built_in_form_components.ex,built_in_events.ex,index.ex,index.html.heex}`, `lib/mydia/downloads/built_in/settings.ex` (drop VPN fields, add `through_vpn`), gettext catalogs
- Test: `test/mydia_web/live/admin_settings_live/vpn_settings_test.exs`, `test/mydia_web/live/admin_settings_live/proxy_settings_test.exs`, `test/mydia_web/live/admin_download_clients_live/built_in_test.exs`

**Interfaces:**
- Consumes: `Mydia.Vpn.status/0`, the `"vpn:status"` topic, `Mydia.Vpn.Status.describe/1`, `Mydia.Config.Schema.Vpn`, Task 2's proxy fields.
- Produces: DOM ids `#vpn-settings-row`, `#vpn-settings-form`, `#proxy-target-select`, `#proxy-category-indexers`, `#proxy-category-metadata`, `#proxy-category-other`, `#built-in-through-vpn`.

- [ ] **Step 1: Write failing LiveView tests.**
  - `/admin/settings` renders `#vpn-settings-row`. Submitting `#vpn-settings-form` with a provider saves `vpn.provider` with category `:vpn`.
  - An env-set field renders read-only with the ENV badge.
  - The status shows the public IP on `{:up, _}` and the described reason on `{:down, :vpn_down}`.
  - `#proxy-target-select` offers "Built-in VPN" only when `vpn.enabled`. Saving it with the three checkboxes stores `proxy.target`, `proxy.indexers`, `proxy.metadata` and `proxy.other`.
  - The built-in client's row no longer renders VPN fields. `#built-in-through-vpn` renders only when the VPN is configured, and saving it stores `built_in_torrent.through_vpn`.
- [ ] **Step 2: Run** `./dev mix test test/mydia_web/live/admin_settings_live test/mydia_web/live/admin_download_clients_live`. Expected: FAIL.
- [ ] **Step 3: Implement** by moving the existing VPN form components and events rather than rewriting them, following the proxy row's row-plus-modal pattern (`lib/mydia_web/components/README.md`). Use daisyUI `filter` checkboxes for the categories.
- [ ] **Step 4: Run** the same tests plus `./dev mix gettext.extract --merge` and the catalog check from `lib/mydia_web/gettext/README.md`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ui): VPN settings row, proxy target and categories (#1543)`

### Task 9: documentation and final verification

**Files:**
- Modify: `docs/using/reference/environment-variables.md`, `docs/using/reference/download-clients.md`, `lib/mydia/downloads/README.md`, the proxy section of the user docs that #1437 added (find it with `grep -rln "MYDIA_PROXY_URL" docs`)

- [ ] **Step 1: Write the docs.**
  - Document the new variables and the moved section.
  - Say the VPN no longer needs the built-in client.
  - Document the torrents-direct toggle.
  - Add a "Blocked indexers" how-to: VPN on, proxy target Built-in VPN, torrents direct.
  - Update the `lib/mydia/downloads/README.md` VPN notes to point at `lib/mydia/vpn/`.
- [ ] **Step 2: Run** `./dev mix precommit` (in foreground chunks if it outruns the 600s cap; see memory notes). Expected: no failures.
- [ ] **Step 3: Check co-changes.** Run `git diff --name-only origin/master...` and confirm that every file in the spec's component list appears. Investigate any file the plan never mentions.
- [ ] **Step 4: Commit.** `docs: VPN split routing (#1543)`
