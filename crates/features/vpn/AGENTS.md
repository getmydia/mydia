# vpn

Feature slice `vpn` (package `mydia-vpn`), mounted at `/api/v1/vpn`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `vpn`. Config keys mapped to this slice (`config:vpn.*`) are listed in `PARITY.toml`.
- No database tables.

## Public API

`VpnFeature` implements `mydia_http::Feature`:

- `settings()` registers all 14 `vpn.*` `SettingDef` constants (`src/settings.rs`) with Elixir's defaults, `"vpn"` category, secret flags (`vpn.openvpn_password`, `vpn.wireguard_private_key`), and `MYDIA_VPN_*` environment variables. `settings::is_enabled(&Config)` mirrors Elixir's `Mydia.Config.Env.VpnEnv` so any non-blank `MYDIA_VPN_SERVICE_PROVIDER` implies `enabled = true`. `settings::control_port` and `settings::proxy_port` clamp to `1..=65535` with fallbacks `47800` and `47801`; the remaining getters feed `VpnConfig` and the settings-file writer.
- `provide()` registers `Arc<VpnService>` (`src/service.rs`) in `Services`.
  - `VpnService` uses `mydia_net::Client::direct()` to query Gluetun's HTTP control API (`/v1/vpn/status`, `/v1/publicip/ip`, `/v1/portforward`) and cycle the tunnel (`PUT /v1/vpn/status` `"stopped"` -> `"running"`, the control server's method). Every Gluetun request sends `x-api-key`, from the test override or `<gluetun_dir>/apikey` (default `/config/gluetun`); a missing key is `Unreachable`.
  - `VpnService::with_control_url` / `with_control_url_and_key` / `set_control_url` / `set_api_key` override the control base URL and key for tests; otherwise it resolves `http://127.0.0.1:<control_port>` per request via `ConfigHandle`.
  - `VpnService::proxy_url()` returns `Some("http://127.0.0.1:<proxy_port>")` when enabled (and `proxy_url_for_host(host)` builds `http://<host>:<proxy_port>`).
  - `after_start` starts the manager (`start_manager`); `stop` stops it (`stop_manager`).
- `VpnError` (`src/error.rs`) implements `mydia_core::error::Classify`.

## Manager, gate, leak check and settings file

Ported from Elixir's `Mydia.Vpn.{Config,Manager,Gate,LeakCheck,Preflight,SettingsFile,Status}`:

- `config.rs`: `VpnConfig::from_config` builds the config from the layered `vpn` section and `built_in_torrent.{through_vpn,listen_port,api_port}`; each of those three falls through a layer it cannot use, exactly as the downloads slice reads them, so both agree on whether torrents are tunneled; `restart_key()` decides whether a reload replaces the gate; `proxy_auth_headers(dir)` reads `<gluetun_dir>/proxyauth` into a Basic `proxy-authorization` header. Warnings cover reserved `MYDIA_VPN_*` variables and moved YAML keys.
- `settings_file.rs`: renders and atomically writes `<gluetun_dir>/settings/settings.env` in the root loop's allowlist order, skipping fields whose `MYDIA_VPN_*` variable is set, rejecting newlines and over-64 KiB content without leaking values, hash = lowercase SHA-256, mode 600 in a mode 700 directory, identical content left untouched. The manager writes it even when the VPN is off (`VPN_ENABLED=false`) and gates on the rendered hash instead of the write result.
- `preflight.rs`: parses `<gluetun_dir>/preflight` and reports the blocking capability reasons (`missing_net_admin`, `missing_tun`, `missing_sys_admin`, `missing_pasta`, `vpn_exec_unusable`, `mydia_is_root`; `src_valid_mark` never blocks).
- `leak_check.rs`: proves torrent (via `vpn-exec curl`) and proxy (through gluetun's `127.0.0.1:<proxy_port>` proxy) traffic leaves through the VPN's public address when known and differs from Mydia's direct address; retries transient failures, reports unreachable apart from a failed verdict, allows the proxy side without Mydia's direct address (its lookup was unreachable) when the VPN's public IP was verified, and fails closed on unparseable addresses. Works with a configurable proxy URL/headers through `mydia_net::Client::for_proxy`.
- `gluetun.rs`: the Gluetun control client with `x-api-key`, parsing JSON even without a JSON content type.
- `gate.rs`: polls every 10 s (preflight, loop-status applied hash/apply timeout, API key, proxy credentials, gluetun status, public/tunnel addresses, network-namespace identity, leak checks with reverify and unreachable tolerance, forwarded/static listen port), writes `Status`, and publishes proxy readiness/credentials/refusal to `mydia_net::vpn`. A tunnel that is not up yet is logged at info for the first minute of a gate (`STARTUP_GRACE`; `StatusSnapshot::starting()` tells the downloads slice) and as an error once that is over; this affects log levels only, never what is blocked.
- `manager.rs`: builds the config and expected hash, writes the settings file, stores the current config, subscribes to `settings.config_reloaded`, and replaces the gate only when `restart_key` changes; clears proxy readiness when the gate is removed.
- `status.rs`: `StatusSnapshot` state and `describe_known`/`describe`/`proxy_unavailable_message` copy matching Elixir, plus the `mydia_net::vpn` publication and a `VpnStatusChanged` event (`vpn.status_changed`, admins) on every status change, so `system`'s health-alert watcher re-gathers at once and the settings and downloads pages refresh.
- `health.rs`: `VpnHealth` implements `mydia_system::hooks::VpnHealthSource` (registered in `provide`): `vpn_down` from `StatusSnapshot::blocking_reason` (immediate for a preflight capability reason) and `vpn_config_moved` from the moved-key warnings, both with Elixir's titles and fix path `/admin/settings#vpn-settings-row`.
- `tile.rs`: the VPN's one-line state (`Mydia.Vpn.Tile`: off, reconnecting, connected, blocked with a leak) that the settings page and the built-in torrent client's panel show, with the provider's label.
- `form.rs`: the settings page's VPN form (`Mydia.Vpn.Settings`): every field with its value or, for a secret, only whether one is stored, the environment variable that locks it, the protocols and port forwarding the provider offers and the preflight's missing capabilities; `save` validates all fields together and stores them in one `Settings::save_many`. A blank secret keeps the stored one.
- `proxy_form.rs`: the outbound proxy form (`proxy.*`, owned by the kernel but edited here because `proxy.target = vpn` needs the VPN's state): masks the URL's password, restores it when the masked form comes back, refuses an unusable URL with Elixir's reason, and tests a URL before it is saved through `mydia_net::test_proxy`.
- Moved YAML keys: `built_in_torrent.vpn_*` keys still in the YAML file are read by the manager and reported as warnings.
- `mydia_net::vpn` (kernel net): `proxy.target = vpn` routes through gluetun's proxy when the gate marks it ready and credentials are published, and refuses (`NetError::ProxyUnavailable`, never direct) when the VPN is unconfigured, connecting, down, leaking or lacks credentials; long-lived clients pick up new credentials without a restart.
- `providers.rs`: gluetun v3.41.3's provider table (`Mydia.Vpn.Providers`: label, protocols, port forwarding); `get` trims, lowercases and maps `pia`.
- `validation.rs`: `Mydia.Vpn.Settings`'s changeset as a `SettingDef::validate` rule attached to every `vpn.*` text/flag def (`settings::defs`): the settings API (`Settings::upsert`, legacy `put_legacy`) overlays the new value on the effective config and refuses a write that leaves an unsupported provider, a type or port forwarding the provider lacks, a line break or more than 4096 bytes, or (while on) missing credentials. Only errors the saved key can break are reported (others are prefixed with their field), and a field an environment variable sets is never blamed. `vpn.provider` and `vpn.type` also carry the changeset's `normalize_identifier` (`SettingDef::normalize_with`), so saves store them trimmed and lowercased. A legacy DELETE (`Settings::delete_override`) runs the same rule on the config without the row (`SettingDef::check_removal`) and refuses a delete that would leave an invalid combination.

## HTTP

Admin-only routes (`AdminUser`) under `/api/v1/vpn` (`src/api.rs`), documented in `Doc` (`OpenAPI`):

- `GET /api/v1/vpn/status` (`operation_id = "vpn_get_status"`) -> `VpnStatus` (returns `200` with `tunnel_status: "off"` when disabled or `"unreachable"` with `error` when Gluetun cannot be reached).
- `POST /api/v1/vpn/test` (`operation_id = "vpn_test_connectivity"`) -> `VpnConnectivityTest` (`503` when disabled or unreachable).
- `POST /api/v1/vpn/restart` (`operation_id = "vpn_restart_tunnel"`) -> `VpnRestartResult` (`503` when disabled or unreachable).
- `GET`/`PUT /api/v1/vpn/settings` (`vpn_get_settings`, `vpn_save_settings`) -> `VpnSettingsView`: the form and the live tile. An invalid save is a 422 with an error per field.
- `GET`/`PUT /api/v1/vpn/proxy` (`vpn_get_proxy`, `vpn_save_proxy`) -> `ProxySettingsView`, and `POST /api/v1/vpn/proxy/test` (`vpn_test_proxy`) -> `ProxyTestResult`.

## Tests and ledger

- `src/settings.rs` unit tests: all 14 `SettingDef` defaults, categories, secret flags, `MYDIA_VPN_*` env overrides, and invalid port fallbacks.
- `src/config.rs`: defaults, interface/type/through-VPN/port/api-port, env names, reserved warnings, moved keys, restart key, proxyauth headers.
- `src/settings_file.rs`: render order/omission/env/blank/off/newline/oversize, hash, private atomic idempotent write, built-in torrent values.
- `src/preflight.rs`: preflight parsing, absent/unreadable, blocking order.
- `src/leak_check.rs`: leak/unreachable/failed verdicts, expected IP, IPv6, direct-unreachable, proxy special cases, response decoding.
- `src/gate.rs`: mock Gluetun poll with API-key header, leak check, forwarded port and readiness; log-tail down reason; preflight and settings-hash gates; startup grace log levels; parsers.
- `src/manager.rs`: disabled/enabled settings file writes, expected hash, restart key changes, render failure keeps state.
- `tests/service.rs`: mock Gluetun HTTP server tests with required `x-api-key` and `PUT` restart (`gluetun_client_reads_status_ip_and_forwarded_port`, `service_status_and_proxy_url_reflect_config_and_gluetun`, `service_restart_and_connectivity_test_cycle_gluetun`).
- `tests/api.rs`: REST auth gating (`401`/`403`), disabled/connected/restart/test endpoints, and OpenAPI `operationId`s.
- `mydia-net` `tests/client.rs::proxy_target_vpn_follows_gate_readiness_and_credentials`: `proxy.target = vpn` refusal and routing through the gate state; `tests/tunnel_dns.rs`: name lookups through a fake gluetun proxy (`dns-proxy` in `docker/vpn-netns-e2e.sh` checks the real one).
- `PARITY.toml`: all 14 `config:vpn.*` entries carry the behaviour tests above; `provider`/`type` are verified by the `validation::tests` and `settings_api` tests (`vpn_settings_store_trimmed_and_lowercased_values`, `vpn_deletes_run_the_same_validation`). Check with `cargo run -p mydia-parity -- check`.
