---
title: "Mydia Has Been Rewritten in Rust"
date: 2026-12-21
summary: "Mydia Server is now written in Rust. Why I rewrote it, how it was built, how to switch from the Elixir server, and how the two compare in benchmarks."
tags: ["development", "server", "rust"]
---

Mydia Server is now written in Rust. The rewrite has been merged into [`master`](https://github.com/getmydia/mydia), the `master` image is the Rust server, and version 0.21 was the last Elixir release.

If you follow `latest`, nothing changes for you yet: it stays on 0.21 until the first Rust release is out.

**Update, December 22:** this post first came out while the rewrite was a preview on the `next` branch. I've updated it now that the rewrite is on `master`.

## But why?

Haven't you seen the hype? It's blazingly fast!

Performance is a big part of it, but the truth is that Elixir never lived up to my expectations, mostly because of my own fault.

When I started Mydia, I wanted to learn Elixir, which I had heard great things about. It was nice for a bit, then LLM coding tools arrived and I turned to them whenever I hit snags. So I never properly learned Elixir, and I don't know how to properly architect an Elixir app. Over time I fixed a lot of my earlier mistakes, but the truth is I still can't properly judge Mydia's codebase.

## Why Rust?

I've worked with Rust for years, and I've hand-built web apps for a long time. When I read Rust code, I can actually tell when something is right and when it's going to cause problems later.

Rust was already part of Mydia anyway. When I built the player connectivity layer, I chose [iroh](https://www.iroh.computer/), a Rust library that handles P2P networking really well. That meant building a Rust core shared by both the Flutter player and the Elixir server through a Rustler NIF, alongside Wasmtime for plugins and another NIF for subtitle sync. It worked, but going through all that trouble to bridge Elixir and Rust always felt weird.

Also, a few months ago I thought about a version of Mydia without media acquisition, and built a small Rust server just to serve media to the player. I never finished it, but the idea stayed in my head.

Moving the server to Rust also simplifies packaging: one native binary (with the new React + TypeScript web UI embedded) handles both SQLite and PostgreSQL at runtime, instead of maintaining two separate Elixir releases and Docker images per architecture.

## Did you just ask Claude?

It's not a straight port using AI. Instead, I got the architecture up and running myself: a Rust workspace split into vertical feature slices (`crates/features/`) on top of a shared kernel, keeping drop-in compatibility with existing Elixir databases, credentials, GraphQL schemas, and WebAssembly plugins. Once that structure was in place, I asked AI to fill in the gaps, this time in a language and architecture I can actually review.

CI also runs a parity harness against the Elixir baseline to check that the GraphQL schemas and behavior stay in sync.

## Trying it

My own server has been running the Rust version since it was still on `next`, but that doesn't mean it's done. There is still a lot to test across real libraries, indexers, download clients, and edge cases, so expect some bugs before the first release.

The image is `ghcr.io/getmydia/mydia:master`, and it works as a drop-in replacement with your existing database, settings, credentials, and Mydia Player. A few things to keep in mind:

- **If you already run `master`, your next pull is the Rust server.** Back up first (see below), or pin `0.21` (`0.21-pg` with PostgreSQL) to stay on Elixir for now.
- The `master` image runs on **x86-64 (`amd64`) and arm64**.
- **One image covers both SQLite and PostgreSQL.** With PostgreSQL, use `master-pg`, which is the same image with PostgreSQL as the default.
- `master` updates on every change that passes CI. To stay on a specific Rust build, use its `master-<commit>` tag, and with PostgreSQL also set `DATABASE_TYPE=postgres`, because that tag starts on SQLite by default. If you were testing `next`, that tag keeps working and is the same image.

### Before you switch

You can switch from any version since 0.1. The first start upgrades the database, which can take a few minutes on a large library. If you run a version before 0.14, read [what changes](https://github.com/getmydia/mydia/blob/master/docs/using/how-to/upgrade-to-rust.md#coming-from-a-version-before-014) for music, book and adult libraries.

**Back up `/config` while Mydia is stopped.** Mydia saves a copy of a SQLite database before it upgrades it, but not of a PostgreSQL one, so dump that yourself first:

```bash
docker compose stop mydia
cp -a ./config/mydia ./config/mydia-before-rust

# PostgreSQL only
docker compose exec -T postgres pg_dump -U mydia mydia > mydia.sql
```

### Try it on a copy first

The safest way to test is on a copy on another port, with your main server stopped or with automatic searches and download clients turned off in the copy so two servers don't download and import the same things:

```bash
cp -a ./config/mydia-before-rust ./config/mydia-copy
```

If you run PostgreSQL, copy the database too. Copying `/config` does not copy Postgres, and using your usual `DATABASE_NAME` would modify your live database:

```bash
docker compose exec postgres createdb -U mydia mydia_copy
docker compose exec -T postgres psql -U mydia -v ON_ERROR_STOP=1 mydia_copy < mydia.sql
```

```yaml
services:
  mydia-copy:
    image: ghcr.io/getmydia/mydia:master
    stop_grace_period: 30s
    environment:
      # Keep the same secrets so 2FA and paired devices keep working
      - SECRET_KEY_BASE=...
      - GUARDIAN_SECRET_KEY=...
      # PostgreSQL only: point at the copied database, not your live one.
      # Leave DATABASE_URL out: it would win over DATABASE_NAME.
      # - DATABASE_TYPE=postgres
      # - DATABASE_NAME=mydia_copy
    volumes:
      - ./config/mydia-copy:/config
      - /path/to/media:/media:ro
    ports:
      - "4001:4000"
```

### Switching and rolling back

To switch your main container, change the image to `ghcr.io/getmydia/mydia:master` (`master-pg` with PostgreSQL), add `stop_grace_period: 30s` (shutdown can wait up to 15 seconds for a running job, longer than Docker's 10-second default), and pull and restart. Volumes, ports, `PUID`/`PGID`, GPU devices, and VPN capabilities stay the same. You will need to sign in to the web UI again.

To go back, stop the container, restore your backup from before the switch, and put back the image of the version you ran before. With PostgreSQL, restore your dump into a new, empty database. Don't start the Elixir server on a database the Rust server has written to.

The [upgrade guide](https://github.com/getmydia/mydia/blob/master/docs/using/how-to/upgrade-to-rust.md) has every step. If you hit a bug, please [open a GitHub issue](https://github.com/getmydia/mydia/issues), mention that you are running the Rust server, and include the output of:

```bash
docker compose exec mydia /app/bin/mydia --version
```

## Benchmarks

These numbers compare production release builds of both servers (`MIX_ENV=prod mix release` on Elixir 1.20 / OTP 29 vs. `cargo build --release` with thin LTO) on the same Linux `x86_64` machine (Intel Core i5-12500H, 32 GiB RAM), against identical copies of a SQLite WAL database with **500 movies, 100 TV shows, 2,014 episodes, and 2,505 media files** (`pool_size = 5`). Every endpoint returned identical JSON response sizes on both servers.

### Memory usage

Measured via `/proc/<pid>/smaps_rollup` (RSS) for Mydia Server and `docker stats` for `mydia-relay`:

| Workload | Elixir | Rust | Reduction |
|---|---:|---:|---:|
| Server, idle after boot | 640 MiB | **83 MiB** | **7.7x less RAM** |
| Server, single active client (`c = 1`) | 637 MiB | **153 MiB** | **4.2x less RAM** |
| Server, 32 concurrent clients (`c = 32`) | 751 MiB | **239 MiB** | **3.1x less RAM** |
| `mydia-relay`, idle container | 58.4 MiB | **1.8 MiB** | **32x less RAM** |

Most of the Rust server's RSS growth under load (`83 MiB` to `239 MiB`) is SQLite's in-process page cache (`64 MiB` cap per pooled connection across 5 connections) rather than Rust heap allocations. Because the web UI is now a client-side SPA subscribed to a shared SSE stream, open browser tabs also don't hold per-tab LiveView state on the server anymore.

### Startup and request performance

| Benchmark | Elixir | Rust | Result |
|---|---:|---:|---|
| Cold startup to HTTP 200 `/health` (warm FS / cold boot) | 1.60-2.84 s (4.56 s cold) | **44-85 ms** (383 ms cold) | **~33x faster boot** |
| GraphQL `MoviesFiltered(first: 50)`, `p50` (`c = 1`) | 31.3 ms | **9.8 ms** | **3.2x lower latency** |
| GraphQL `MoviesFiltered(first: 50)`, throughput (`c = 32`) | 19.6 req/s (`1,603 ms` p50) | **119.4 req/s** (`256 ms` p50) | **6.1x throughput** |
| GraphQL `TvShowsFiltered(first: 50)`, `p50` (`c = 1`) | 84.2 ms | **27.1 ms** | **3.1x lower latency** |
| GraphQL `TvShowsFiltered(first: 50)`, throughput (`c = 32`) | 12.4 req/s (`2,773 ms` p99) | **22.2 req/s** (`1,472 ms` p99) | **1.8x throughput** |
| REST `GET /api/v1/media/:show_id`, `p50` (`c = 1`) | 1.30 ms | **0.87 ms** | **1.5x faster** |
| REST `GET /api/v1/media/:show_id`, throughput (`c = 32`) | 732 req/s (`105.7 ms` p99) | **1,458 req/s** (`23.9 ms` p99) | **2.0x throughput, 4.4x lower p99** |
| GraphQL `TvShowDetail`, `p50` (`c = 1`) | 18.0 ms | **15.8 ms** | **1.15x faster** (`c = 1`) |

Elixir still beats Rust on `TvShowDetail` at 32 concurrent clients (188 req/s vs. 117 req/s), so there is still room to optimize.

### Binary and Docker image size

| Artifact (`linux/amd64`) | Elixir | Rust | Difference |
|---|---:|---:|---|
| Server app payload (uncompressed) | ~239 MB x 2 DB builds | **109.1 MB** single binary (SPA + SQLite + Postgres) | **2.2x smaller** (1 build instead of 2) |
| Server Docker image (compressed pull) | 304.1 MB x 2 (`:latest` + `:latest-pg`) | **~245 MB** full image (or **~45 MB** minimal distroless) | 1 image per arch, **6.8x smaller** minimal |
| `mydia-relay` Docker image | 64.2 MB (25.7 MB pull) | **16.3 MB** (~7.6 MB pull on `distroless/static`) | **3.9x smaller** |

Most of the ~245 MB full server image is runtime tooling rather than Mydia itself (~180 MB for `ffmpeg` and Intel/Mesa VA-API & Vulkan GPU transcoding drivers, plus ~20 MB for `rqbit` and `gluetun`). Dropping ERTS and shipping one image for both databases still makes pulls smaller.

If you give it a spin, let me know how it goes [on GitHub](https://github.com/getmydia/mydia/issues).
