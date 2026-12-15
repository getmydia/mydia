# vpn

Feature slice `vpn` (package `mydia-vpn`), mounted at `/api/v1/vpn`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `vpn`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- No tables.

## Public API

None yet. `VpnFeature` implements `mydia_http::Feature` with no routes.

## Tests and ledger

- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.
