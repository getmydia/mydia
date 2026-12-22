# Architecture

Mydia Server is one Rust binary, `mydia`. It serves the REST API, the web UI, the
player's GraphQL API and the media streams, and runs the background jobs.

| Part | Built with |
|---|---|
| Server | Rust, axum, SeaORM, SQLite or PostgreSQL |
| Web UI (`web/`) | React, TypeScript, Vite, Tailwind, daisyUI |
| Player (`player/`) | Flutter, with a Rust peer-to-peer core |
| Plugins | WebAssembly, run in Wasmtime |
| Metadata relay (`crates/relay`) | Rust, its own binary and image |

## Slices

The server is split into slices, one crate per product area under
`crates/features/` (library, downloads, streaming, ...). A slice owns its
tables, API routes, jobs, events and settings. Slices call each other through
their public service APIs or react to events, and never read each other's
tables. Shared infrastructure is in `crates/kernel/`.

[`AGENTS.md`](https://github.com/getmydia/mydia/blob/master/AGENTS.md) has the full
rules and the directory map.

## API

The web UI uses the REST API under `/api/v1`, described by OpenAPI. Its
TypeScript client is generated from that description. The player uses GraphQL at
`/api/graphql`, whose schema is in `parity/graphql/`.

## Data

The server uses the same database schema as the Elixir server, so an existing
install can switch without a conversion. Media paths are stored relative to
their library folder, so a library can move.

Jobs are rows in the database. A restart resumes them.

## External services

Metadata comes from the metadata relay, which caches the providers, so an
install needs no API keys of its own. Torrents and Usenet go through the built-in
clients or an external one, and searches through indexers such as Prowlarr
or the built-in Cardigann engine.
