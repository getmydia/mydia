# services.mydia: the server as a systemd service, on SQLite or PostgreSQL.
#
# Every variable set below is one the server reads
# (docs/using/reference/environment-variables.md). The server reads secrets
# from its environment only, so the unit takes them as systemd credentials and
# the start script exports them: they never reach the Nix store or
# `systemctl show`.
{ config, lib, pkgs, ... }:

let
  cfg = config.services.mydia;
  inherit (lib) mkEnableOption mkOption mkIf types literalExpression optional optionalAttrs;

  isPostgres = cfg.database.type == "postgres";
  isLocalPostgres = isPostgres && cfg.database.createLocally;
  # A Unix socket carries no TLS, and needs none.
  verifyTls = isPostgres && !isLocalPostgres && cfg.database.sslMode == "verify";

  downloadClientType = types.submodule {
    options = {
      type = mkOption {
        type = types.enum [ "qbittorrent" "transmission" "rqbit" "rtorrent" "sabnzbd" "nzbget" ];
        description = "Type of download client.";
      };
      host = mkOption {
        type = types.str;
        default = "localhost";
        description = "Host of the download client.";
      };
      port = mkOption {
        type = types.port;
        description = "Port of the download client.";
      };
      username = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "Username for authentication.";
      };
      passwordFile = mkOption {
        type = types.nullOr types.path;
        default = null;
        description = "File containing the password, or the API key for SABnzbd.";
      };
      useSsl = mkOption {
        type = types.bool;
        default = false;
        description = "Whether to connect over TLS.";
      };
    };
  };

  # The declared download clients, each with the prefix of its variables. The
  # server groups DOWNLOAD_CLIENT_<index>_* by any index, so these stay clear of
  # the numbers used in extraEnvironment.
  downloadClients = lib.imap1
    (i: name: cfg.downloadClients.${name} // {
      inherit name;
      prefix = "DOWNLOAD_CLIENT_NIXOS${toString i}";
    })
    (lib.attrNames cfg.downloadClients);

  # What both the server and mydia-cli need to find the database, the settings
  # and the data. Not secret.
  baseEnvironment = {
    HOME = cfg.dataDir;
    # Under the deprecated MYDIA_ names, here and in serverEnvironment, so that
    # extraEnvironment can replace them by either name: the new one wins.
    # Where the Elixir releases kept the certificates and the remote access
    # identity, so paired devices stay paired.
    MYDIA_DATA_DIR = "${cfg.dataDir}/priv/data";
    MYDIA_GENERATED_DIR = "${cfg.dataDir}/generated";
    LOG_LEVEL = cfg.logLevel;
    PORT = toString cfg.port;
    DATABASE_TYPE = cfg.database.type;
  } // optionalAttrs (config.time.timeZone != null) {
    TZ = config.time.timeZone;
  } // (if isPostgres then {
    # The local server is reached over its socket, where it knows the service by
    # its system user (services.postgresql below): no password to keep.
    DATABASE_HOST = if isLocalPostgres then "/run/postgresql" else cfg.database.host;
    DATABASE_PORT = toString cfg.database.port;
    DATABASE_NAME = cfg.database.name;
    DATABASE_USER = cfg.database.user;
    DATABASE_SSL_MODE = if verifyTls then "verify-full" else "disable";
  } // optionalAttrs verifyTls {
    # The server itself trusts only public authorities. This adds the ones in
    # security.pki.
    PGSSLROOTCERT = "/etc/ssl/certs/ca-certificates.crt";
  } else {
    DATABASE_PATH = cfg.database.path;
  }) // optionalAttrs cfg.oidc.enable ({
    OIDC_ENABLED = "true";
    OIDC_ISSUER = cfg.oidc.issuer;
    OIDC_SCOPES = lib.concatStringsSep " " cfg.oidc.scopes;
  } // optionalAttrs (cfg.oidc.discoveryDocumentUri != null) {
    OIDC_DISCOVERY_DOCUMENT_URI = cfg.oidc.discoveryDocumentUri;
  });

  serverEnvironment = {
    MYDIA_TORRENT_STATE_PATH = "${cfg.dataDir}/rqbit";
    MYDIA_TORRENT_DOWNLOAD_PATH = cfg.torrentDownloadDir;
  } // optionalAttrs cfg.flareSolverr.enable {
    FLARESOLVERR_ENABLED = "true";
    FLARESOLVERR_URL = cfg.flareSolverr.url;
    FLARESOLVERR_TIMEOUT = toString cfg.flareSolverr.timeout;
    FLARESOLVERR_MAX_TIMEOUT = toString cfg.flareSolverr.maxTimeout;
  } // lib.mergeAttrsList (map
    (client: {
      "${client.prefix}_NAME" = client.name;
      "${client.prefix}_TYPE" = client.type;
      "${client.prefix}_HOST" = client.host;
      "${client.prefix}_PORT" = toString client.port;
      "${client.prefix}_USE_SSL" = lib.boolToString client.useSsl;
    } // optionalAttrs (client.username != null) {
      "${client.prefix}_USERNAME" = client.username;
    })
    downloadClients);

  # Secrets by variable name, each the path of the file that holds it.
  # Configuration loads only when these are present, for mydia-cli too.
  # Without its keys mydia-cli would generate a set the server never uses.
  baseSecrets = {
    SECRET_KEY = cfg.secretKeyBaseFile;
    JWT_SECRET_KEY = cfg.guardianSecretKeyFile;
  } // optionalAttrs (isPostgres && !isLocalPostgres && cfg.database.passwordFile != null) {
    DATABASE_PASSWORD = cfg.database.passwordFile;
  } // optionalAttrs cfg.oidc.enable {
    OIDC_CLIENT_ID = cfg.oidc.clientIdFile;
    OIDC_CLIENT_SECRET = cfg.oidc.clientSecretFile;
  };

  serverSecrets = baseSecrets // lib.listToAttrs (map
    (client: lib.nameValuePair
      "${client.prefix}_${if client.type == "sabnzbd" then "API_KEY" else "PASSWORD"}"
      client.passwordFile)
    (lib.filter (client: client.passwordFile != null) downloadClients));

  # Exports $1 from the file $2. An empty file stops here: the server would
  # otherwise report the variable as missing, or sign in with a blank password.
  loadSecret = ''
    load_secret() {
      if ! [ -s "$2" ]; then
        echo "mydia: the file for $1 is missing, empty or unreadable" >&2
        exit 1
      fi
      export "$1=$(<"$2")"
    }
  '';

  # The host and listenAddress options, unless extraEnvironment or an
  # EnvironmentFile sets the variable. That can be under its deprecated name,
  # which would lose to the new one if both were set.
  addressDefaults = ''
    if [ -z "''${URL_HOST-}''${PHX_HOST-}" ]; then
      export URL_HOST=${lib.escapeShellArg cfg.host}
    fi
    if [ -z "''${LISTEN_ADDRESS-}''${PHX_IP-}" ]; then
      export LISTEN_ADDRESS=${lib.escapeShellArg cfg.listenAddress}
    fi
  '';

  startScript = pkgs.writeShellScript "mydia-start" ''
    set -euo pipefail
    ${loadSecret}
    ${lib.concatMapStrings (name: ''
      load_secret ${name} "$CREDENTIALS_DIRECTORY/${name}"
    '') (lib.attrNames serverSecrets)}
    ${addressDefaults}
    exec ${lib.getExe' cfg.package "mydia"} serve
  '';

  # The CLI against the running server's database: the unit's environment, then
  # the service user. A database file root created would be unreadable to the
  # server.
  cli = pkgs.writeShellScriptBin "mydia-cli" ''
    set -euo pipefail
    ${loadSecret}
    drop=()
    if [ "$EUID" = 0 ]; then
      drop=(${pkgs.util-linux}/bin/setpriv --reuid ${lib.escapeShellArg cfg.user} --regid ${lib.escapeShellArg cfg.group} --init-groups --)
    elif [ "$(${pkgs.coreutils}/bin/id -un)" != ${lib.escapeShellArg cfg.user} ]; then
      echo "mydia-cli: run it as root or as "${lib.escapeShellArg cfg.user}", for example with sudo" >&2
      exit 1
    fi
    ${lib.concatStrings (lib.mapAttrsToList (name: value: ''
      export ${name}=${lib.escapeShellArg value}
    '') (baseEnvironment // cfg.extraEnvironment))}
    ${addressDefaults}
    ${lib.concatStrings (lib.mapAttrsToList (name: file: ''
      load_secret ${name} ${lib.escapeShellArg file}
    '') baseSecrets)}
    exec "''${drop[@]}" ${lib.getExe' cfg.package "mydia-cli"} \
      --config ${lib.escapeShellArg "${cfg.dataDir}/config/config.yml"} "$@"
  '';

  postgresUnit =
    if config.systemd.targets ? postgresql then "postgresql.target" else "postgresql.service";

  stateDir = "/var/lib/mydia";
  isUnder = parent: path: path == parent || lib.hasPrefix "${parent}/" path;

  databaseDir = dirOf cfg.database.path;

  # Directories to create. systemd makes and owns stateDir (StateDirectory).
  createdDirs = lib.filter (dir: dir != stateDir) (lib.unique (
    [ cfg.dataDir ]
    ++ optional (!isPostgres) databaseDir
    ++ optional (!isUnder cfg.dataDir cfg.torrentDownloadDir) cfg.torrentDownloadDir
  ));

  # Without the ones inside another: each becomes a mount of its own in the
  # service, which hard links cannot cross and which must exist beforehand.
  writablePaths =
    let
      all = lib.unique (map toString (
        [ cfg.dataDir cfg.torrentDownloadDir ]
        ++ optional (!isPostgres) databaseDir
        ++ cfg.mediaLibraries
      ));
    in
    lib.filter (path: !lib.any (parent: parent != path && isUnder parent path) all) all;

  # A path as one word of a unit or tmpfiles line: a media folder's name may
  # hold spaces, and % starts a specifier.
  quotePath = path: "\"${lib.replaceStrings [ "\\" "\"" "%" ] [ "\\\\" "\\\"" "%%" ] (toString path)}\"";

  underHome = lib.any (path: lib.any (home: isUnder home path) [ "/home" "/root" "/run/user" ]) writablePaths;
in
{
  imports = [
    (lib.mkRenamedOptionModule [ "services" "mydia" "databasePath" ] [ "services" "mydia" "database" "path" ])
  ];

  options.services.mydia = {
    enable = mkEnableOption "Mydia media manager";

    package = mkOption {
      type = types.package;
      defaultText = literalExpression "mydia.packages.\${system}.default";
      description = "The Mydia package to use. One package serves both databases.";
      example = literalExpression "mydia.packages.\${system}.default.override { webPlayer = null; }";
    };

    port = mkOption {
      type = types.port;
      default = 4000;
      description = "Port for the web interface.";
    };

    host = mkOption {
      type = types.str;
      default = "localhost";
      description = "Public host name, used in the links Mydia generates.";
    };

    listenAddress = mkOption {
      type = types.str;
      default = "127.0.0.1";
      description = "Address to listen on: an IPv4 address, or `::` for every IPv6 and IPv4 address.";
    };

    database = {
      type = mkOption {
        type = types.enum [ "sqlite" "postgres" ];
        default = "sqlite";
        description = "Database backend.";
      };

      # SQLite options
      path = mkOption {
        type = types.path;
        default = "${stateDir}/mydia.db";
        description = "Path to the SQLite database file (only used when type = sqlite).";
      };

      # PostgreSQL options
      host = mkOption {
        type = types.str;
        default = "localhost";
        description = "PostgreSQL host. Not used with createLocally (only used when type = postgres).";
      };

      port = mkOption {
        type = types.port;
        default = 5432;
        description = "PostgreSQL port (only used when type = postgres).";
      };

      name = mkOption {
        type = types.str;
        default = "mydia";
        description = "PostgreSQL database name (only used when type = postgres).";
      };

      user = mkOption {
        type = types.str;
        default = "mydia";
        description = "PostgreSQL user (only used when type = postgres).";
      };

      passwordFile = mkOption {
        type = types.nullOr types.path;
        default = null;
        description = "File containing the PostgreSQL password. Not needed with createLocally (only used when type = postgres).";
      };

      createLocally = mkOption {
        type = types.bool;
        default = true;
        description = ''
          Whether to set up a PostgreSQL server on this machine (only used when
          type = postgres). Mydia connects over its Unix socket and signs in as
          its system user, without a password. `database.name` and
          `database.user` must then be the same.
        '';
      };

      sslMode = mkOption {
        type = types.enum [ "verify" "disable" ];
        default = "disable";
        description = ''
          TLS for the PostgreSQL connection (only used when type = postgres,
          without createLocally).
          `verify` requires TLS and checks the server's certificate and host
          name. Add a private certificate authority with
          `security.pki.certificateFiles`.
        '';
      };
    };

    dataDir = mkOption {
      type = types.path;
      default = stateDir;
      description = "Directory for Mydia data files.";
    };

    mediaLibraries = mkOption {
      type = types.listOf types.path;
      default = [ ];
      description = ''
        Folders Mydia may write to: your libraries, and the folder your
        download client saves to. Everything else outside dataDir is read-only
        to the service.

        List the folder that holds both downloads and libraries when they share
        a file system. Listed one by one they are separate mounts to the
        service, and imports then copy files instead of hard linking them.
      '';
      example = [ "/mnt/media" ];
    };

    torrentDownloadDir = mkOption {
      type = types.path;
      default = "${cfg.dataDir}/downloads";
      defaultText = literalExpression ''"''${config.services.mydia.dataDir}/downloads"'';
      description = "Where the built-in torrent client saves downloads.";
      example = "/mnt/media/downloads";
    };

    secretKeyBaseFile = mkOption {
      type = types.path;
      description = ''
        File containing the secret that signs session cookies, at least 32
        characters. Generate one with `openssl rand -base64 48`.
      '';
      example = "/run/secrets/mydia/secret_key_base";
    };

    guardianSecretKeyFile = mkOption {
      type = types.path;
      default = cfg.secretKeyBaseFile;
      defaultText = literalExpression "config.services.mydia.secretKeyBaseFile";
      description = ''
        File containing the secret that signs access tokens, at least 32
        characters. Generate one with `openssl rand -base64 48`.
      '';
      example = "/run/secrets/mydia/guardian_secret";
    };

    user = mkOption {
      type = types.str;
      default = "mydia";
      description = "User account under which Mydia runs.";
    };

    group = mkOption {
      type = types.str;
      default = "mydia";
      description = "Group under which Mydia runs.";
    };

    openFirewall = mkOption {
      type = types.bool;
      default = false;
      description = "Whether to open the firewall for the web interface.";
    };

    logLevel = mkOption {
      type = types.enum [ "debug" "info" "warning" "error" ];
      default = "info";
      description = "Log level for the application.";
    };

    oidc = {
      enable = mkEnableOption "OIDC authentication";

      issuer = mkOption {
        type = types.str;
        description = "OIDC issuer URL.";
        example = "https://auth.example.com/application/o/mydia/";
      };

      discoveryDocumentUri = mkOption {
        type = types.nullOr types.str;
        default = null;
        description = "OIDC discovery document URI (defaults to issuer/.well-known/openid-configuration).";
      };

      clientIdFile = mkOption {
        type = types.path;
        description = "File containing the OIDC client ID.";
        example = "/run/secrets/mydia/oidc_client_id";
      };

      clientSecretFile = mkOption {
        type = types.path;
        description = "File containing the OIDC client secret.";
        example = "/run/secrets/mydia/oidc_client_secret";
      };

      scopes = mkOption {
        type = types.listOf types.str;
        default = [ "openid" "profile" "email" ];
        description = "OIDC scopes to request.";
      };
    };

    downloadClients = mkOption {
      type = types.attrsOf downloadClientType;
      default = { };
      description = ''
        Download clients, by the name shown in Mydia. A client added in the web
        interface under the same name takes precedence.
      '';
      example = literalExpression ''
        {
          main = {
            type = "qbittorrent";
            host = "localhost";
            port = 8080;
            username = "admin";
            passwordFile = "/run/secrets/mydia/qbittorrent_password";
          };
        }
      '';
    };

    flareSolverr = {
      enable = mkEnableOption "FlareSolverr integration";

      url = mkOption {
        type = types.str;
        default = "http://localhost:8191";
        description = "FlareSolverr URL.";
      };

      timeout = mkOption {
        type = types.int;
        default = 60000;
        description = "FlareSolverr timeout in milliseconds.";
      };

      maxTimeout = mkOption {
        type = types.int;
        default = 120000;
        description = "FlareSolverr maximum timeout in milliseconds.";
      };
    };

    extraEnvironment = mkOption {
      type = types.attrsOf types.str;
      default = { };
      description = ''
        Extra environment variables for the service. They are stored in the
        world-readable Nix store, so keep secrets out of them.
      '';
      example = {
        ENABLE_PLAYER = "false";
      };
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.listenAddress == "::"
          || builtins.match "[0-9]{1,3}(\\.[0-9]{1,3}){3}" cfg.listenAddress != null;
        message = "services.mydia.listenAddress must be an IPv4 address or \"::\", not \"${cfg.listenAddress}\".";
      }
      {
        assertion = isLocalPostgres -> cfg.database.name == cfg.database.user;
        message = ''
          services.mydia.database.name and services.mydia.database.user must be the
          same with createLocally. To use a database with another owner, create both
          yourself and set createLocally = false.
        '';
      }
    ];

    systemd.services.mydia = {
      description = "Mydia Media Manager";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      # postgresql.target also waits for the database and its owner to exist.
      after = [ "network-online.target" ] ++ optional isLocalPostgres postgresUnit;
      requires = optional isLocalPostgres postgresUnit;

      unitConfig.WantsMountsFor = map quotePath writablePaths;

      environment = baseEnvironment // serverEnvironment // cfg.extraEnvironment;

      serviceConfig = {
        Type = "exec";
        User = cfg.user;
        Group = cfg.group;
        # Where the server looks for config/config.yml.
        WorkingDirectory = cfg.dataDir;
        ExecStart = startScript;
        Restart = "on-failure";
        RestartSec = 5;

        LoadCredential = lib.mapAttrsToList (name: file: "${name}:${file}") serverSecrets;

        # Hardware transcoding: the GPU's render node. PrivateDevices would
        # hide it.
        SupplementaryGroups = [ "render" "video" ];

        # Security hardening
        NoNewPrivileges = true;
        PrivateTmp = true;
        ProtectSystem = "strict";
        # `true` would hide a library kept under /home.
        ProtectHome = if underHome then "read-only" else true;
        ProtectKernelTunables = true;
        ProtectKernelModules = true;
        ProtectControlGroups = true;
        # AF_NETLINK: iroh (remote access) enumerates the host's interfaces
        # over netlink. Without it the node advertises none of its interface
        # (LAN) addresses and iroh's network-change detection breaks.
        RestrictAddressFamilies = [ "AF_INET" "AF_INET6" "AF_UNIX" "AF_NETLINK" ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        MemoryDenyWriteExecute = false; # Plugins are WebAssembly, compiled at run time.
        LockPersonality = true;
        SystemCallArchitectures = "native";

        ReadWritePaths = map quotePath writablePaths;

        StateDirectory = "mydia";
        StateDirectoryMode = "0750";
      };
    };

    # The `:` sets mode and owner only when the directory is created.
    systemd.tmpfiles.rules = map
      (dir: "d ${quotePath dir} :0750 :${cfg.user} :${cfg.group} -")
      createdDirs;

    environment.systemPackages = [ cli ];

    users.users.${cfg.user} = {
      isSystemUser = true;
      group = cfg.group;
      home = cfg.dataDir;
      description = "Mydia service user";
    };

    users.groups.${cfg.group} = { };

    services.postgresql = mkIf isLocalPostgres {
      enable = true;
      ensureDatabases = [ cfg.database.name ];
      ensureUsers = [{
        name = cfg.database.user;
        ensureDBOwnership = true;
      }];
      # Only the service's system user may sign in as the database user, which
      # can have another name.
      identMap = "mydia ${cfg.user} ${cfg.database.user}";
      authentication = "local ${cfg.database.name} ${cfg.database.user} peer map=mydia";
    };

    networking.firewall.allowedTCPPorts = mkIf cfg.openFirewall [ cfg.port ];
  };
}
