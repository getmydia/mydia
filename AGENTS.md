# AGENTS.md

mydia-rs is a Rust port of the Elixir [mydia](../mydia) media server: one binary (`mydia`), a SeaORM data layer that runs on SQLite or Postgres against the same schema Elixir uses, a REST/OpenAPI API for a TypeScript SPA, and a player GraphQL API. See the [design spec](docs/superpowers/specs/2026-12-14-mydia-rs-port-design.md) for goals, decisions and phases.

## Directory map

```
crates/
  kernel/      core, db, jobs, events, http, config, net (shared infrastructure)
  features/    one crate per feature slice
  shared/      crates copied from mydia/native
  server/      the binary: registers features, embeds the SPA, CLI
web/           TypeScript SPA (src/features/<feature> mirrors crates/features)
parity/        inventory generator, reports
docs/          roadmap (docs/plan) and design specs (docs/superpowers/specs)
```

`Cargo.toml` lists workspace `members` explicitly (no globs). A new crate must be added to `members`.

## Slice rules (spec section 3.2)

A slice is one crate under `crates/features/` owning one product area end to end: domain logic and service API, its SeaORM entities and queries, post-baseline migrations, REST routes and OpenAPI paths, player GraphQL types, job workers and cron, events, settings keys, tests, `PARITY.toml`, and its own `AGENTS.md`. Each exposes one value implementing the kernel `Feature` trait.

1. Slices depend on kernel crates freely.
2. A slice uses another slice only through its public service API, never its entities or tables. The dependency graph has no cycles.
3. Cross-slice reactions go through events where possible.
4. Slices are coarse, roughly one per Elixir context group. Avoid many thin slices.
5. API layers are thin: REST handlers and GraphQL resolvers call the service API and hold no business logic.

Every slice error enum implements `mydia_core::error::Classify`. Inject time through `mydia_core::clock::Clock`.

Array columns (`TextArray`) need the entity's `before_save` re-encode hook; bulk writes and filters on array columns go through a `mydia-db` dialect helper (to be added with the first consumer).

## Tests

```
cargo nextest run --workspace                      # all tests
cargo nextest run -p mydia-core                    # one crate
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

Database tests run on SQLite always, and on Postgres when `MYDIA_TEST_POSTGRES_URL` is set. CI sets it and sets `MYDIA_REQUIRE_POSTGRES=1`, which makes a missing URL a failure.
