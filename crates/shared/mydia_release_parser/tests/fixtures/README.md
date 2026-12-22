# Release parser test fixtures (JSON)

JSON conversions of the Elixir golden fixtures in
`mydia/test/fixtures/release_parser/`:

- `sonarr_corpus.json` — from `sonarr_corpus.exs` (1,348 cases, 21 exclusions)
- `radarr_corpus.json` — from `radarr_corpus.exs` (957 cases, 33 exclusions)
- `bitmagnet_sample.json` — from `bitmagnet_sample.exs` (2 mock cases)

All top-level fields (`source`, `source_ref`, `harvested_at`, `sampled_at`,
`cases`, `exclusions`) and per-case fields (`input`, `expected`,
`source_method`, `info_hash`, `soft_truth`) are preserved. Elixir atom keys
become JSON string keys; `nil` becomes `null`; Elixir tuples in `exclusions`
become JSON arrays; atom values (`:no_params`, `:unknown_params`, ...) become
strings.

Upstream Sonarr/Radarr license attribution: see the source Elixir fixture
readme and `UPSTREAM_LICENSE.md` in the mydia repo (GPL-3.0-only upstream,
one-way compatible with AGPL-3.0-or-later per GPL §13). These JSON files are
derivative test data.
