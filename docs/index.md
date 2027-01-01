# Mydia

**Your personal media companion**

A modern, self-hosted media management platform for tracking, organizing, and monitoring your media library.

!!! info "Mydia 1.0"
    Mydia 1.0 is a stable release, and it is still improving. Please open [issues](https://github.com/getmydia/mydia/issues) for anything that goes wrong, or [feature requests](https://github.com/getmydia/mydia/issues/new). If you run 0.21 or older, read [Upgrade to the Rust server](using/how-to/upgrade-to-rust.md) first.

## Features

- **Unified Media Management** - Track both movies and TV shows with rich metadata from TMDB/TVDB
- **Automated Downloads** - Background search and download with quality profiles and smart release ranking
- **Automatic Quality Upgrades** - A bounded daily sweep replaces files scoring below your profile's cutoff, and re-checks the replacement before trashing anything
- **Download Clients** - qBittorrent, Transmission, rqbit, rTorrent, SABnzbd, NZBGet, and debrid support
- **Indexer Integration** - Search via Prowlarr and Jackett for finding releases
- **Built-in Indexer Library** - Native Cardigann support (experimental, limited testing)
- **Multi-User System** - Built-in admin/guest roles with request approval workflow
- **SSO Support** - Local authentication plus OIDC/OpenID Connect integration
- **Release Calendar** - Track upcoming releases and monitor episodes
- **Import Lists** - Sync trending, popular, upcoming, and custom TMDB lists to auto-add content
- **Remote Access** - P2P connectivity for the Flutter player via iroh (experimental)
- **Media Playback** - HLS streaming with on-the-fly transcoding (experimental)
- **Plugins** - Sandboxed WebAssembly plugins, including watched-state sync with Plex and Simkl
- **Modern Real-Time UI** - Live updates and responsive design

## Where to Start

<div class="grid cards" markdown>

-   **New to Mydia**

    Follow the [Get Mydia running](using/tutorials/get-mydia-running.md) tutorial
    and have a working instance with an admin account in about 10 minutes.

    There are guides for [Portainer](using/how-to/install-portainer.md),
    [TrueNAS](using/how-to/install-truenas.md),
    [Unraid](using/how-to/install-unraid.md) and
    [Synology](using/how-to/install-synology.md).

-   **Have a specific task**

    The [how-to guides](using/how-to/index.md) cover installation, connecting
    clients and indexers, deployment, and everything else you do once Mydia is
    running.

-   **Looking something up**

    The [reference](using/reference/index.md) section lists environment
    variables, configuration options, and schemas.

-   **Want to know why**

    [Explanation](using/explanation/index.md) covers why Mydia works the way it
    does, including how it compares to Radarr and Sonarr.

-   **Building a plugin**

    [Building Plugins](plugins/index.md) covers the plugin sandbox, the event
    model, and how to write, test, and ship one.

-   **Contributing to Mydia**

    [Contributing](contributing/setup.md) covers the development environment,
    testing, and the codebase's architecture.

</div>

## Screenshots

<div class="grid cards" markdown>

-   **Dashboard**

    ![Dashboard](https://raw.githubusercontent.com/getmydia/mydia/master/screenshots/homepage.png)

-   **Movies**

    ![Movies](https://raw.githubusercontent.com/getmydia/mydia/master/screenshots/movies.png)

-   **TV Shows**

    ![TV Shows](https://raw.githubusercontent.com/getmydia/mydia/master/screenshots/tv-shows.png)

-   **Series**

    ![Series](https://raw.githubusercontent.com/getmydia/mydia/master/screenshots/series.png)

-   **Calendar**

    ![Calendar](https://raw.githubusercontent.com/getmydia/mydia/master/screenshots/calendar.png)

-   **Mydia Player**

    ![Mydia Player](https://raw.githubusercontent.com/getmydia/mydia/master/screenshots/player-desktop.png)

</div>

## Getting Help

- [GitHub Issues](https://github.com/getmydia/mydia/issues) - Bug reports and feature requests
- [Documentation](https://docs.mydia.dev) - Full documentation

## Tech Stack

- Rust server, one binary (axum, SeaORM, SQLite/PostgreSQL)
- React + TypeScript web UI, with Tailwind CSS + daisyUI
- Flutter player for phones, TVs, desktops, and the web
