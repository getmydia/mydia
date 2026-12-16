# remote_access

Feature slice `remote_access` (package `mydia-remote-access`), mounted at `/api/v1/remote-access`. Slice rules: root `AGENTS.md` and spec §3.2.

## What it owns

- Elixir contexts (`[contexts]` in `parity/slices.toml`): `p2p`, `remote_access`. Individual modules, jobs, routes and config keys mapped to this slice are listed in `PARITY.toml`.
- Tables (`table:` entries in `PARITY.toml`), one entity each in `src/entities/`: `pairing_claims`, `remote_access_config`, `remote_devices`.

## Public API

`RemoteAccessFeature` implements `mydia_http::Feature` (no routes yet). `provide` registers the [`RemoteAccess`] service (as itself), `accounts`' `dyn DeviceDirectory` (`hooks_impl::Devices`) and `system`'s `dyn InstanceIdentity` (`hooks_impl::Identity`); `start` spawns the host supervisor, `stop` shuts the host down. `entities` is public for this crate's tests; other slices must not use it (spec §3.2 rule 2).

- Settings (`src/settings.rs`): `remote_access.enabled` (`ENABLE_REMOTE_ACCESS`, default true; a non-boolean env value turns remote access off, where Elixir refuses to boot) and `remote_access.relay_urls` (`IROH_RELAY_URL`, comma-separated). `relay_url_ok` is the one https-with-host rule; `relay_urls(config)` errors on a non-https entry from env or YAML (the host is then not started) and skips a stored row holding one.
- `RemoteAccess` (`src/config.rs`): `enabled()` = the player switch and the setting, read per call; `existing_config()` (oldest `remote_access_config` row, never creates) and `config()` (creates it with a UUID `instance_id` when absent: Elixir's `Provision`); `set_direct_urls`, `detected_direct_urls()` (`DirectUrls.detect_all`: `EXTERNAL_URL`, public IP URLs, `ADDITIONAL_DIRECT_URLS`, LAN sslip.io URLs on `PORT`/`HTTPS_PORT` (4443); the public IP lookup is skipped when `PUBLIC_IP_ENABLED` is `false`/`0`); `status()` (`enabled` only while the host runs, the `Ready` node address, peer count); `sync_host()` (stop, then if enabled: provision, check relays, resolve the relay list, start); `spawn_supervisor(events)` runs `sync_host` once and again on every `settings.config_reloaded` for a `remote_access.*` key.
- Relays (`src/relays.rs`): `resolve(config, net, cache_dir)`, first match wins: configured URLs; `GET <metadata relay>/client-config` `p2p.relays` (3 s, https only, written to `<keypair dir>/relays.json`); that cache; `https://cae1-1.relay.mydia.dev`. The metadata relay is `METADATA_RELAY_URL`, then `RELAY_URL`, then `https://relay.mydia.dev`. The host passes `mydia_net::Client::direct()` (Elixir never proxies this fetch).
- Host (`src/host.rs`): `HostSettings::from_config` (keypair `P2P_KEYPAIR_PATH`, else `$MYDIA_DATA_DIR/p2p_keypair.bin`, else `priv/data/p2p_keypair.bin`; `P2P_BIND_PORT`). `host_config` loads the raw 32-byte key or creates the file (mode 0600) only when absent, refuses a file of any other size, and hands the bytes to `mydia_p2p_core` (`keypair_path: None`, so the core never writes it). `node_id(&HostConfig)` is the public key. `P2pHost` starts and stops `mydia_p2p_core::Host` and pumps its events: `Ready` stores the node address, enriched in a task with this machine's addresses on the iroh port (`direct_urls::enrich_node_addr`); peer connect, type change and disconnect keep the peer map; `Ping` is answered with `Pong`; other requests go to the installed `P2pHandler` under 256 concurrent requests and a 25 s deadline, and HLS streams under 256 concurrent streams. No handler, or over a limit: `Error("Request failed")` / the stream aborted.
- `P2pHandler` (the seam the p2p request handlers fill): `request(&Peer, MydiaRequest) -> MydiaResponse` and `hls(&Peer, HlsRequest, stream_id, HlsResponder)`; install with `remote.host().set_handler(Arc)`. `Peer { id, connection_type }`.
- Devices (`src/hooks_impl.rs`): `login_device` finds or creates by (user, `client_device_id`) with `login_changeset`'s checks and an Argon2 hash of a token nobody holds; a lost insert race returns the winner's row. `verify_device_token` checks Argon2 against every non-revoked device (off the async threads). `touch` claims an in-memory 300 s window per device, then runs one conditional `UPDATE` (skips rows seen within 300 s). `online(last_seen_at, now)`: seen within 900 s.
- GraphQL (`src/graphql.rs`): `remoteAccessStatus` (signed-in users) from `RemoteAccess::status`.

## Entities

- Generated with `sea-orm-cli generate entity --entity-format dense` from the baseline schema, then column types replaced by the `mydia_db::types` codecs (UUIDs, timestamps, JSON maps, dates, floats, string arrays) and relations to other slices' tables removed. Keep new columns in the same style.
- `unique` / `unique_key` attributes appear only where the column set is exactly a plain (not partial, not expression) unique index on both backends; `tests/entities.rs` checks this with `assert_unique_keys_are_indexes`. The generated `find_by_*`/`delete_by_*` helpers are only safe on such keys.
- String-array columns (`TextArray`) in `remote_access_config` are re-encoded for the backend in `before_save`: write them only through `ActiveModel` `insert`/`update`/`save`, and do not filter on them (see `mydia_db::types`).

## Tests and ledger

- `tests/entities.rs`: one row per owned table round-trips through its entity on SQLite and Postgres.
- `tests/host.rs`: relay precedence (a fake metadata relay on localhost), the https rule, provisioning, keypair identity, the device directory and the switch. `tests/graphql.rs`: `remoteAccessStatus` and its SDL. No test starts an iroh host or touches the network; server tests set `ENABLE_REMOTE_ACCESS=false` (Elixir's `start_remote_access: false`).
- `PARITY.toml`: parity ledger for every Elixir surface this slice owns. Check with `cargo run -p mydia-parity -- check`.
