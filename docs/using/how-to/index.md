# How-to Guides

How-to guides are recipes for accomplishing a specific task, assuming you
already have Mydia running. Jump to the one you need; you do not have to read
them in order.

If you are starting from nothing, begin with a
[tutorial](../tutorials/index.md) instead.

- [Installation](install-docker-compose.md) - install Mydia with Docker Compose or the Docker CLI
- [Install on Portainer](install-portainer.md) - run Mydia as a stack
- [Install on TrueNAS](install-truenas.md) - run Mydia as a custom app
- [Install on Unraid](install-unraid.md) - run Mydia as a Docker container
- [Install on Synology](install-synology.md) - run Mydia as a Container Manager project
- [Install without Docker](install-binary.md) - run the downloadable server on Linux, macOS or Windows
- [Download clients](connect-download-client.md) - connect a torrent, usenet, or debrid client
- [Indexers](connect-indexer.md) - connect Prowlarr, Jackett, or a Cardigann indexer
- [Cardigann indexers](cardigann-indexers.md) - configure Mydia's built-in Cardigann support
- [Managing libraries](manage-libraries.md) - create, scan, and maintain library paths
- [Custom themes](custom-themes.md) - import a daisyUI theme and share it
- [S3 storage](s3-storage.md) - keep a library in an S3-compatible bucket
- [Adding media](add-media.md) - search for and add media you do not already have
- [Importing an existing collection](import-existing-collection.md) - bring files already on disk into a library
- [Quality profiles](quality-profiles.md) - create and assign quality profiles
- [Automatic quality upgrades](automatic-quality-upgrades.md) - replace files that fall below your cutoff with better releases
- [User management](manage-users.md) - roles, accounts, and the request system
- [SSO/OIDC configuration](sso-oidc.md) - configure single sign-on
- [Plugins](plugins.md) - install, configure, update and remove plugins
- [Plugin sources](plugin-sources.md) - add a third-party plugin catalog
- [PostgreSQL support](postgresql.md) - run Mydia on PostgreSQL instead of SQLite
- [Reverse proxy](reverse-proxy.md) - put Mydia behind Nginx, Traefik, or Caddy
- [HTTPS with your own domain](https-certificate.md) - get a trusted certificate from Let's Encrypt without a reverse proxy
- [Tailscale](tailscale.md) - open the web interface away from home over your private network
- [Backup and restore](backup-restore.md) - back up and restore the database and configuration
- [Updating Mydia](update-mydia.md) - update your installation or track a pre-release build
- [Monitoring and logs](monitor-and-logs.md) - check health and view logs
- [Monitoring with Prometheus](monitoring-with-prometheus.md) - scrape Mydia's metrics
- [NixOS deployment](nixos.md) - deploy Mydia declaratively on NixOS
- [Installing the player on Linux](install-player-linux.md) - install Mydia Player as a Flatpak or a tarball
- [Plex, Jellyfin and Stash in the player](connect-other-servers.md) - browse and play from other media servers (experimental)
- [Remote access](remote-access.md) - connect the mobile app to your instance from anywhere
- [Beta builds](beta-builds.md) - try player prereleases on any platform
- [Upgrade to the Rust server](upgrade-to-rust.md) - move from the Elixir server (any version up to 0.21) to the Rust one
