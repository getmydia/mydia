# NixOS Deployment

This guide covers deploying Mydia declaratively on NixOS using the provided flake and module.

!!! warning "Pin the flake to 0.21"
    The module runs the Elixir server and has not been ported to the
    [Rust server](upgrade-to-rust.md) yet, so the main branch does not provide
    it. Pin the flake to the `v0.21.0` tag, as below. To run the Rust server on
    NixOS, use the Docker image with `virtualisation.oci-containers`.

## Flake Configuration

```nix
# flake.nix
{
  inputs.mydia.url = "github:getmydia/mydia/v0.21.0";

  outputs = { self, nixpkgs, mydia }: {
    nixosConfigurations.myserver = nixpkgs.lib.nixosSystem {
      modules = [ mydia.nixosModules.default ./configuration.nix ];
    };
  };
}
```

## Module Configuration

```nix
# configuration.nix
{
  services.mydia = {
    enable = true;
    host = "mydia.example.com";
    secretKeyBaseFile = "/run/secrets/mydia/secret_key_base";
    guardianSecretKeyFile = "/run/secrets/mydia/guardian_secret_key";
    mediaLibraries = [ "/mnt/media/movies" "/mnt/media/tv" ];
  };
}
```

## Module Options

Every option lives under `services.mydia`.

### Core

| Option | Type | Default | Purpose |
|---|---|---|---|
| `enable` | bool | `false` | Turn the service on |
| `package` | package | the flake's | Which build to run |
| `host` | str | `"localhost"` | Public hostname, used for URL generation |
| `port` | port | `4000` | Web interface port |
| `listenAddress` | str | `"127.0.0.1"` | Bind address. Change it or put a proxy in front. |
| `dataDir` | path | `"/var/lib/mydia"` | Application data directory |
| `mediaLibraries` | list of paths | `[]` | Paths the service is granted read access to |
| `user` / `group` | str | `"mydia"` | Service account |
| `openFirewall` | bool | `false` | Open `port` in the firewall |
| `logLevel` | enum | `"info"` | `debug`, `info`, `warning`, or `error` |
| `extraEnvironment` | attrs of str | `{}` | Any environment variable not covered by an option |

`extraEnvironment` is the escape hatch: anything in
[Environment Variables](../reference/environment-variables.md) can be set through
it, including feature flags such as `ENABLE_PLAYER` and `ENABLE_REMOTE_ACCESS`.

### Secrets

| Option | Type | Purpose |
|---|---|---|
| `secretKeyBaseFile` | path | File containing `SECRET_KEY_BASE`. Required. |
| `guardianSecretKeyFile` | path | File containing `GUARDIAN_SECRET_KEY`. Defaults to `secretKeyBaseFile`. |

Both are read from files rather than set inline, so secrets never land in the Nix
store.

Each file must exist and be non-empty. An empty secrets file is now a startup
failure naming the variable, rather than something the service boots through:
a blank signing key would otherwise be accepted and used to both sign and
verify tokens. Generate one with `mix guardian.gen.secret` or
`openssl rand -base64 48`.

### Database

| Option | Type | Default | Purpose |
|---|---|---|---|
| `database.type` | `"sqlite"` or `"postgres"` | `"sqlite"` | Backend. Must match the package variant. |
| `database.path` | path | `"/var/lib/mydia/mydia.db"` | SQLite file (sqlite only) |
| `database.host` | str | `"localhost"` | Postgres host |
| `database.port` | port | `5432` | Postgres port |
| `database.name` | str | `"mydia"` | Postgres database |
| `database.user` | str | `"mydia"` | Postgres user |
| `database.passwordFile` | path or null | `null` | Not needed with local peer auth |
| `database.createLocally` | bool | `true` | Provision a local PostgreSQL instance |
| `database.sslMode` | `"verify"` or `"disable"` | `"disable"` | Use `verify` for remote Postgres over SSL |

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
`username`, `passwordFile`, and `useSsl`:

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

### FlareSolverr

| Option | Type | Default |
|---|---|---|
| `flareSolverr.enable` | bool | `false` |
| `flareSolverr.url` | str | `"http://localhost:8191"` |
| `flareSolverr.timeout` | int | `60000` |
| `flareSolverr.maxTimeout` | int | `120000` |

## Worked Examples

The repository carries three complete configurations you can copy:
[`minimal.nix`](https://github.com/getmydia/mydia/blob/v0.21.0/examples/nixos/minimal.nix),
[`full.nix`](https://github.com/getmydia/mydia/blob/v0.21.0/examples/nixos/full.nix),
and
[`with-oidc.nix`](https://github.com/getmydia/mydia/blob/v0.21.0/examples/nixos/with-oidc.nix).
The module itself is
[`nix/module.nix`](https://github.com/getmydia/mydia/blob/v0.21.0/nix/module.nix),
which is the authoritative option list if this page ever falls behind.

## Next Steps

- [Managing Libraries](manage-libraries.md) - Point Mydia at the paths you listed in `mediaLibraries`
- [Reverse Proxy](reverse-proxy.md) - Put TLS in front of `listenAddress`
- [Backing Up and Restoring](backup-restore.md) - The unit snapshots the SQLite database before migrating, nothing backs up the rest of `dataDir` for you
- [Monitoring and Logs](monitor-and-logs.md) - Where to look when the unit misbehaves
