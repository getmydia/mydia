# NixOS Deployment

This guide covers deploying Mydia declaratively on NixOS using the provided flake and module.

!!! warning "Coming from 0.21 or older?"
    The module now runs the [Rust server](upgrade-to-rust.md). Back up before you
    switch. See [Upgrade from the Elixir server](#upgrade-from-the-elixir-server).

## Flake Configuration

```nix
# flake.nix
{
  inputs.mydia.url = "github:getmydia/mydia";

  outputs = { self, nixpkgs, mydia }: {
    nixosConfigurations.myserver = nixpkgs.lib.nixosSystem {
      modules = [ mydia.nixosModules.default ./configuration.nix ];
    };
  };
}
```

The module installs the package from the same flake: the server, the web player
and the tools they need, such as ffmpeg. The first build compiles the server and
can take a while. x86-64 and ARM (aarch64) Linux are supported.

Leave out `inputs.mydia.inputs.nixpkgs.follows`: the package is built and tested
with the nixpkgs the flake pins.

## Module Configuration

```nix
# configuration.nix
{
  services.mydia = {
    enable = true;
    host = "mydia.example.com";
    secretKeyBaseFile = "/run/secrets/mydia/secret_key_base";
    guardianSecretKeyFile = "/run/secrets/mydia/guardian_secret_key";
    mediaLibraries = [ "/mnt/media" ];
  };
}
```

Create the first user after the switch:

```bash
sudo mydia-cli user add you --role=admin
```

`mydia-cli` is on every user's path and needs root. It uses the service's
database and settings. `sudo mydia-cli --help` lists the other commands.

## Module Options

Every option lives under `services.mydia`.

### Core

| Option | Type | Default | Purpose |
|---|---|---|---|
| `enable` | bool | `false` | Turn the service on |
| `package` | package | the flake's | Which build to run. One package serves both databases. |
| `host` | str | `"localhost"` | Public hostname, used for URL generation |
| `port` | port | `4000` | Web interface port |
| `listenAddress` | str | `"127.0.0.1"` | Bind address: an IPv4 address, or `"::"` for all. Change it or put a proxy in front. |
| `dataDir` | path | `"/var/lib/mydia"` | Application data directory |
| `mediaLibraries` | list of paths | `[]` | Folders the service may write to. See [Media folders](#media-folders). |
| `torrentDownloadDir` | path | `"${dataDir}/downloads"` | Where the built-in torrent client saves downloads |
| `user` / `group` | str | `"mydia"` | Service account |
| `openFirewall` | bool | `false` | Open `port` in the firewall |
| `logLevel` | enum | `"info"` | `debug`, `info`, `warning`, or `error` |
| `extraEnvironment` | attrs of str | `{}` | Any environment variable not covered by an option |

`extraEnvironment` is the escape hatch: anything in
[Environment Variables](../reference/environment-variables.md) can be set through
it, including feature flags such as `ENABLE_PLAYER` and `ENABLE_REMOTE_ACCESS`.
These values end up in the Nix store, which every user can read, so do not put
secrets there.

`openFirewall` opens only `port`. Open these yourself if you need them:

- TCP 4443, for the mobile app to reach the server directly on your network.
- TCP and UDP 51413, for the built-in torrent client to accept connections.

### Media folders

The service sees the rest of the system as read-only. `mediaLibraries` lists what
it may write to: your libraries, and the folder your download client saves to.

If downloads and libraries share a disk, list the folder that contains both
(`/mnt/media`) instead of each one. Mydia can then hard link a download into the
library. With separate entries it has to copy, which takes time and disk space.

The service also needs ordinary file permissions there. The usual way is a shared
group:

```nix
users.users.mydia.extraGroups = [ "media" ];
```

### Secrets

| Option | Type | Purpose |
|---|---|---|
| `secretKeyBaseFile` | path | File containing `SECRET_KEY_BASE`. Required. |
| `guardianSecretKeyFile` | path | File containing `GUARDIAN_SECRET_KEY`. Defaults to `secretKeyBaseFile`. |

Both are read from files rather than set inline, so secrets never land in the Nix
store.

Each must hold at least 32 characters. Generate one with
`openssl rand -base64 48`. The service does not start with a missing or empty
file, and its log names the variable.

### Database

| Option | Type | Default | Purpose |
|---|---|---|---|
| `database.type` | `"sqlite"` or `"postgres"` | `"sqlite"` | Backend |
| `database.path` | path | `"/var/lib/mydia/mydia.db"` | SQLite file (sqlite only) |
| `database.host` | str | `"localhost"` | Postgres host. Not used with `createLocally`. |
| `database.port` | port | `5432` | Postgres port |
| `database.name` | str | `"mydia"` | Postgres database |
| `database.user` | str | `"mydia"` | Postgres user |
| `database.passwordFile` | path or null | `null` | File with the password. Not needed with `createLocally`. |
| `database.createLocally` | bool | `true` | Provision a local PostgreSQL instance. Mydia signs in as its system user, without a password. `database.name` and `database.user` must be the same. |
| `database.sslMode` | `"verify"` or `"disable"` | `"disable"` | `verify` requires TLS and checks the certificate. Not used with `createLocally`. |

With `sslMode = "verify"` the certificate must come from an authority your system
trusts. To add a private one:

```nix
security.pki.certificateFiles = [ ./my-ca.pem ];
```

A self-signed server certificate is refused. Create an authority and have it
sign the server's certificate.

### OIDC

| Option | Type | Default | Purpose |
|---|---|---|---|
| `oidc.enable` | bool | `false` | Turn on SSO |
| `oidc.issuer` | str | required | Issuer URL |
| `oidc.discoveryDocumentUri` | str or null | derived from issuer | Override the discovery document |
| `oidc.clientIdFile` | path | required | File containing the client ID |
| `oidc.clientSecretFile` | path | required | File containing the client secret |
| `oidc.scopes` | list of str | `[ "openid" "profile" "email" ]` | Requested scopes |

See [SSO / OIDC](sso-oidc.md) for provider setup, and note the redirect URI
caveat there if you are not serving Mydia over https.

### Download clients

`downloadClients` is an attribute set. Each entry takes `type`, `host`, `port`,
`username`, `passwordFile`, and `useSsl`. The types are `qbittorrent`,
`transmission`, `rqbit`, `rtorrent`, `sabnzbd` and `nzbget`. For SABnzbd,
`passwordFile` holds the API key.

```nix
services.mydia.downloadClients = {
  main = {
    type = "qbittorrent";
    host = "localhost";
    port = 8080;
    username = "admin";
    passwordFile = "/run/secrets/mydia/qbittorrent_password";
  };
};
```

The entry's name is the client's name in Mydia. A client you added in the web
interface under the same name wins.

### FlareSolverr

| Option | Type | Default |
|---|---|---|
| `flareSolverr.enable` | bool | `false` |
| `flareSolverr.url` | str | `"http://localhost:8191"` |
| `flareSolverr.timeout` | int | `60000` |
| `flareSolverr.maxTimeout` | int | `120000` |

## Hardware transcoding

The service has access to the GPU. Turn on the graphics drivers, and add the video
driver your card needs:

```nix
hardware.graphics = {
  enable = true;
  extraPackages = [ pkgs.intel-media-driver ]; # Intel, Broadwell and newer
};
```

AMD needs nothing beyond `enable`.

## Change the package

`override` changes what the package contains:

```nix
services.mydia.package = mydia.packages.x86_64-linux.default.override {
  webPlayer = null;    # leave out the web player
  ffmpeg = pkgs.ffmpeg; # another ffmpeg build
};
```

## Upgrade from the Elixir server

You can switch from any release up to 0.21 directly. Your configuration carries
over: the options have the same names, and the data stays where it is.

1. Stop Mydia and make a copy to go back to. Use your own paths and names if you
   changed `dataDir` or the `database` options:

    ```bash
    sudo systemctl stop mydia
    sudo cp -a /var/lib/mydia /var/lib/mydia-before-rust
    # Only if databasePath is outside dataDir
    sudo cp -a /srv/mydia/mydia.db* /var/lib/mydia-before-rust/
    # PostgreSQL only. For a server on another machine, add -h and -U
    sudo -u postgres pg_dump mydia > mydia.sql
    ```

    Check that the copy holds `mydia.db`, or that `mydia.sql` has the
    line `PostgreSQL database dump complete` near its end.

2. Remove the version from the flake's URL if it has one, run
   `nix flake update mydia`, and switch.

The first start upgrades the database, which can take a few minutes on a large
library. Follow it with `journalctl -u mydia -f`. If you run a version before 0.14,
read [what changes](upgrade-to-rust.md#coming-from-a-version-before-014) first. The
saved records are in `/var/lib/mydia/priv/data/archives`.

Check these if you use them:

- **`downloadClients`**: 0.21 ignored them, so you may have added the same client in
  the web interface. Both now show up. Remove one, or give them the same name.
  For a client on another machine, set `useSsl` if it offers TLS: without it the
  password crosses the network unencrypted.
- **`mediaLibraries`**: 0.21 could only read these folders. Mydia can now write to
  them, which importing and deleting need. Remove a folder from the list to keep it
  read-only.
- **`database.sslMode = "verify"`**: 0.21 connected without TLS. A connection to
  another machine now fails unless the server offers a certificate your system
  trusts.
- **`database.createLocally`**: 0.21 let every account on the machine open the
  database. Now only Mydia's system user can, over the Unix socket.
- **`databasePath`** is now `database.path`. The old name still works, with a
  warning.

To go back, stop Mydia, restore the copy and the dump, and pin the version you ran
before. See [Go back](upgrade-to-rust.md#go-back).

## What is not included

The [built-in VPN](../reference/environment-variables.md#built-in-torrent-client)
works only in the Docker image. On NixOS, run a VPN on the system, or a download
client behind one.

## Worked Examples

The repository carries three complete configurations you can copy:
[`minimal.nix`](https://github.com/getmydia/mydia/blob/master/examples/nixos/minimal.nix),
[`full.nix`](https://github.com/getmydia/mydia/blob/master/examples/nixos/full.nix),
and
[`with-oidc.nix`](https://github.com/getmydia/mydia/blob/master/examples/nixos/with-oidc.nix).
The module itself is
[`nix/module.nix`](https://github.com/getmydia/mydia/blob/master/nix/module.nix),
which is the authoritative option list if this page ever falls behind.

## Next Steps

- [Managing Libraries](manage-libraries.md) - Point Mydia at the paths you listed in `mediaLibraries`
- [Reverse Proxy](reverse-proxy.md) - Put TLS in front of `listenAddress`
- [Backing Up and Restoring](backup-restore.md) - Mydia snapshots the SQLite database before migrating, nothing backs up the rest of `dataDir` for you
- [Monitoring and Logs](monitor-and-logs.md) - Where to look when the unit misbehaves
