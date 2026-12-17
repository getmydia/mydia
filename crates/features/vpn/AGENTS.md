# vpn

Feature slice `vpn` (package `mydia-vpn`), mounted at `/api/v1/vpn`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `vpn`. Config keys mapped to this slice (`config:vpn.*`) are listed in `PARITY.toml`.
- No database tables.

## Public API

`VpnFeature` implements `mydia_http::Feature`:

- `settings()` registers all 14 `vpn.*` `SettingDef` constants (`src/settings.rs`) with Elixir's defaults, `"vpn"` category, secret flags (`vpn.openvpn_password`, `vpn.wireguard_private_key`), and `MYDIA_VPN_*` environment variables. `settings::is_enabled(&Config)` mirrors Elixir's `Mydia.Config.Env.VpnEnv` so any non-blank `MYDIA_VPN_SERVICE_PROVIDER` implies `enabled = true`. `settings::control_port` and `settings::proxy_port` clamp to `1..=65535` with fallbacks `47800` and `47801`.
- `provide()` registers `Arc<VpnService>` (`src/service.rs`) in `Services`.
  - `VpnService` uses `mydia_net::Client::direct()` (never `reqwest` directly) to query Gluetun's HTTP control API (`/v1/vpn/status`, `/v1/publicip/ip`, `/v1/portforward`) and cycle the tunnel (`/v1/vpn/status` `"stopped"` -> `"running"` via `Client::post_json`; `mydia_net::Client` currently exposes `get_json`/`post_json`/`delete` without `put_json`).
  - `VpnService::with_control_url` / `VpnService::set_control_url` override the control base URL for tests; otherwise it resolves `http://127.0.0.1:<control_port>` per request via `ConfigHandle`.
  - `VpnService::proxy_url()` returns `Some("http://127.0.0.1:<proxy_port>")` when enabled (and `proxy_url_for_host(host)` builds `http://<host>:<proxy_port>`).
- `VpnError` (`src/error.rs`) implements `mydia_core::error::Classify`.

## HTTP

Admin-only routes (`AdminUser`) under `/api/v1/vpn` (`src/api.rs`), documented in `Doc` (`OpenAPI`):

- `GET /api/v1/vpn/status` (`operation_id = "vpn_get_status"`) -> `VpnStatus` (returns `200` with `tunnel_status: "off"` when disabled or `"unreachable"` with `error` when Gluetun cannot be reached).
- `POST /api/v1/vpn/test` (`operation_id = "vpn_test_connectivity"`) -> `VpnConnectivityTest` (`503` when disabled or unreachable).
- `POST /api/v1/vpn/restart` (`operation_id = "vpn_restart_tunnel"`) -> `VpnRestartResult` (`503` when disabled or unreachable).

## Tests and ledger

- `src/settings.rs` unit tests: all 14 `SettingDef` defaults, categories, secret flags, `MYDIA_VPN_*` env overrides, and invalid port fallbacks.
- `tests/service.rs`: mock Gluetun HTTP server tests (`gluetun_client_reads_status_ip_and_forwarded_port`, `service_status_and_proxy_url_reflect_config_and_gluetun`, `service_restart_and_connectivity_test_cycle_gluetun`).
- `tests/api.rs`: REST auth gating (`401`/`403`), disabled/connected/restart/test endpoints, and OpenAPI `operationId`s.
- `PARITY.toml`: all 14 `config:vpn.*` entries marked `verified` with JUnit evidence. `SIMPLIFIED(vpn)` markers cover the out-of-process Gluetun manager/gate lifecycle (Phase 5) and provider/type form validation. Check with `cargo run -p mydia-parity -- check`.
