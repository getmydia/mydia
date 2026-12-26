# services.mydia (nix/module.nix) in a NixOS VM, on SQLite or PostgreSQL:
# checks.nixos-module and checks.nixos-module-postgres.
#
# Both boot the shipped package and check what a user relies on: the server
# answers, the CLI creates a user who can sign in, the web player and the tools
# the server runs are there, the secrets stay out of the unit, and the service
# stops cleanly.
#
#   sqlite    adds the options that only pass values on: a download client with
#             a password, OIDC, and a library whose path holds a space.
#   postgres  adds a second machine that connects to the first one's PostgreSQL
#             over verified TLS with a password, and keeps its data in a
#             directory of its own.
{ pkgs, lib, mydiaModule, database }:

let
  isPostgres = database == "postgres";

  secrets = {
    secret_key_base = "test-secret-key-base-that-is-at-least-32-characters-long";
    guardian_secret = "test-guardian-secret-that-is-at-least-32-characters-long";
    oidc_client_id = "test-oidc-client-id";
    oidc_client_secret = "test-oidc-client-secret";
    client_password = "test-client-password";
    db_password = "test-db/pass@word";
  };

  # A private authority and its certificate for a PostgreSQL server at host name
  # `machine`. Two certificates, because the server's TLS library accepts no
  # authority's certificate as a host's.
  tls = pkgs.runCommand "mydia-test-tls" { nativeBuildInputs = [ pkgs.openssl ]; } ''
    mkdir $out
    openssl req -x509 -newkey rsa:2048 -nodes -days 36500 \
      -subj "/CN=mydia test authority" -keyout ca-key.pem -out $out/ca.pem
    openssl req -x509 -newkey rsa:2048 -nodes -days 36500 \
      -CA $out/ca.pem -CAkey ca-key.pem \
      -subj /CN=machine -addext subjectAltName=DNS:machine -addext basicConstraints=critical,CA:FALSE \
      -keyout $out/key.pem -out $out/cert.pem
  '';

  common = {
    imports = [ mydiaModule ];

    # Root-only files, as a secret manager leaves them. Real ones never pass
    # through the store.
    system.activationScripts.mydiaTestSecrets = ''
      mkdir -p -m 0700 /run/test-secrets
      ${lib.concatStrings (lib.mapAttrsToList (name: value: ''
        (umask 077; echo ${lib.escapeShellArg value} > /run/test-secrets/${name})
      '') secrets)}
    '';

    services.mydia = {
      enable = true;
      secretKeyBaseFile = "/run/test-secrets/secret_key_base";
      guardianSecretKeyFile = "/run/test-secrets/guardian_secret";
    };

    time.timeZone = "Europe/Paris";
    virtualisation.memorySize = 2048;
    virtualisation.cores = 2;
    # The server keeps 5 GB free on the download volume before it accepts a
    # torrent; nothing here downloads one.
    virtualisation.diskSize = 2048;
  };

  sqliteNode = {
    systemd.tmpfiles.rules = [ "d \"/srv/media library\" 0755 mydia mydia -" ];
    services.mydia = {
      mediaLibraries = [ "/srv/media library" ];
      downloadClients.main = {
        type = "qbittorrent";
        port = 8080;
        username = "admin";
        passwordFile = "/run/test-secrets/client_password";
      };
      oidc = {
        enable = true;
        issuer = "https://auth.example.com/";
        clientIdFile = "/run/test-secrets/oidc_client_id";
        clientSecretFile = "/run/test-secrets/oidc_client_secret";
      };
    };
  };

  postgresNode = {
    services.mydia.database = {
      type = "postgres";
      name = "media";
      user = "media";
    };

    networking.firewall.allowedTCPPorts = [ 5432 ];
    services.postgresql = {
      enableTCPIP = true;
      ensureDatabases = [ "remote" ];
      ensureUsers = [{ name = "remote"; ensureDBOwnership = true; }];
      settings = {
        ssl = true;
        ssl_cert_file = "/run/postgres-tls/cert.pem";
        ssl_key_file = "/run/postgres-tls/key.pem";
      };
      authentication = "hostssl remote remote all scram-sha-256";
    };
    systemd.tmpfiles.rules = [
      "d /run/postgres-tls 0700 postgres postgres -"
      "C /run/postgres-tls/cert.pem 0600 postgres postgres - ${tls}/cert.pem"
      "C /run/postgres-tls/key.pem 0600 postgres postgres - ${tls}/key.pem"
    ];
  };

  remoteNode = {
    # A deprecated name still overrides the listenAddress option.
    systemd.services.mydia.serviceConfig.EnvironmentFile =
      "${pkgs.writeText "mydia-legacy-env" "PHX_IP=0.0.0.0\n"}";
    security.pki.certificateFiles = [ "${tls}/ca.pem" ];
    # Below the state directory, but not the one systemd creates.
    services.mydia.dataDir = "/var/lib/mydia/custom";
    services.mydia.database = {
      type = "postgres";
      createLocally = false;
      host = "machine";
      name = "remote";
      user = "remote";
      passwordFile = "/run/test-secrets/db_password";
      sslMode = "verify";
    };
    # Started by the test, once the database user has its password.
    systemd.services.mydia.wantedBy = lib.mkForce [ ];
  };
in
pkgs.testers.nixosTest {
  name = "mydia-module-${database}";

  nodes = {
    machine.imports = [ common (if isPostgres then postgresNode else sqliteNode) ];
  } // lib.optionalAttrs isPostgres {
    remote.imports = [ common remoteNode ];
  };

  testScript = ''
    import json

    secrets = json.loads('${builtins.toJSON secrets}')
    api = "http://localhost:4000"
    password = "smoke-password-123"


    def wait_healthy(node):
        node.wait_for_unit("mydia.service")
        # Stops waiting once the unit fails for good or restarts.
        node.wait_until_succeeds(f"curl -sf {api}/health", timeout=120)


    def create_user_and_sign_in(node):
        node.succeed(
            f"mydia-cli user add smoke@test.local smoke --password={password} --role=admin"
        )
        node.succeed("mydia-cli user list | grep smoke@test.local")
        node.succeed(
            f"curl -sf -o /dev/null -c /tmp/jar -H 'Origin: {api}'"
            f" -d 'user[username]=smoke' -d 'user[password]={password}' {api}/auth/local/login"
        )
        node.succeed(f"curl -sf -b /tmp/jar {api}/api/v1/accounts/me | grep smoke@test.local")


    machine.start()

    with subtest("the server answers"):
        wait_healthy(machine)
        machine.succeed("curl -sfk https://localhost:4443/health")

    with subtest("the web interface is the real build"):
        page = machine.succeed(f"curl -sfL -H 'Accept: text/html' {api}/")
        assert 'id="root"' in page and "placeholder" not in page, page

    with subtest("the CLI creates a user who can sign in"):
        create_user_and_sign_in(machine)
        machine.fail("sudo -u nobody mydia-cli user list")
        machine.fail("find /var/lib/mydia -name secrets.json | grep .")

    with subtest("the web player is served to a signed-in user"):
        machine.succeed(
            f"curl -sfL -b /tmp/jar -H 'Accept: text/html' {api}/player/ | grep flutter_bootstrap.js"
        )

    with subtest("no secret is in the unit or the Nix store"):
        unit = machine.succeed("systemctl show mydia.service; systemctl cat mydia.service")
        script = machine.succeed("cat $(systemctl cat mydia.service | sed -n 's/^ExecStart=//p')")
        for name, value in secrets.items():
            assert value not in unit, f"{name} is in the unit"
            assert value not in script, f"{name} is in the start script"

    with subtest("the server runs as its user, in its own directory"):
        machine.succeed("test $(stat -c %U:%G /var/lib/mydia) = mydia:mydia")
        pid = machine.succeed("systemctl show -P MainPID mydia.service").strip()
        machine.succeed(f"test $(stat -c %U /proc/{pid}) = mydia")
        machine.succeed("test -s /var/lib/mydia/priv/data/p2p_keypair.bin")
        # An uploaded avatar goes to the generated files.
        machine.succeed(
            "echo iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+M8AAAMBAQDJ/pLvAAAAAElFTkSuQmCC"
            " | base64 -d > /tmp/avatar.png"
        )
        machine.succeed(
            "curl -sf -b /tmp/jar -H 'x-mydia-csrf: 1' -H 'Content-Type: image/png' -X PUT"
            f" --data-binary @/tmp/avatar.png {api}/api/v1/accounts/me/avatar"
        )
        machine.succeed("ls /var/lib/mydia/generated/avatars/*")

    with subtest("the tools the server runs are on its PATH"):
        path = machine.succeed(
            f"tr '\\0' '\\n' < /proc/{pid}/environ | sed -n 's/^PATH=//p'"
        ).strip()
        for command in ["ffmpeg -version", "ffprobe -version", "fpcalc -version", "rqbit --version"]:
            machine.succeed(f"env -i PATH={path} {command}")
        machine.succeed(f"env -i PATH={path} sh -c 'command -v vainfo openssl df'")
        groups = machine.succeed(f"grep ^Groups: /proc/{pid}/status").split()[1:]
        for group in ["render", "video"]:
            gid = machine.succeed(f"getent group {group} | cut -d: -f3").strip()
            assert gid in groups, f"the service is not in the group {group}: {groups}"

    ${if isPostgres then ''
      with subtest("the data is in PostgreSQL"):
          machine.succeed("sudo -u postgres psql -d media -tAc 'SELECT email FROM users' | grep smoke@test.local")
          machine.fail("test -e /var/lib/mydia/mydia.db")

      with subtest("only the service's user can open the local database"):
          machine.succeed("sudo -u mydia psql -U media -d media -c 'SELECT 1'")
          machine.fail("sudo -u nobody psql -U media -d media -c 'SELECT 1'")
          machine.fail("sudo -u nobody psql -w -h 127.0.0.1 -U media -d media -c 'SELECT 1'")

      with subtest("the built-in torrent client runs on a new install"):
          machine.wait_until_succeeds("pgrep -u mydia rqbit", timeout=60)
          machine.succeed("test -d /var/lib/mydia/downloads && test -d /var/lib/mydia/rqbit")

      with subtest("another machine connects over verified TLS"):
          machine.succeed(
              "sudo -u postgres psql -c \"ALTER USER remote PASSWORD '" + secrets["db_password"] + "'\""
          )
          remote.start()
          remote.wait_for_unit("multi-user.target")
          remote.succeed("systemctl start mydia.service")
          remote.wait_until_succeeds(f"curl -sf {api}/health", timeout=60)
          # PHX_IP from the EnvironmentFile, not the listenAddress default.
          remote.succeed("ss -Hltn 'sport = :4000' | grep -F 0.0.0.0:4000")
          machine.succeed("ss -Hltn 'sport = :4000' | grep -F 127.0.0.1:4000")
          create_user_and_sign_in(remote)
          machine.succeed(
              "sudo -u postgres psql -tAc 'SELECT DISTINCT ssl FROM pg_stat_ssl JOIN pg_stat_activity"
              " USING (pid) WHERE usename = $$remote$$' | grep -x t"
          )
          # The certificate names `machine`, so its address alone is refused.
          address = remote.succeed("getent hosts machine | cut -d' ' -f1").strip()
          refused = remote.fail(
              "sed 's/^export DATABASE_HOST=.*/export DATABASE_HOST=" + address + "/'"
              " $(command -v mydia-cli) > /tmp/cli; bash /tmp/cli user list 2>&1"
          )
          assert "certificate" in refused.lower(), refused
    '' else ''
      with subtest("the data is in SQLite"):
          machine.succeed("test $(stat -c %U /var/lib/mydia/mydia.db) = mydia")

      with subtest("the declared download client is there, with its password"):
          clients = machine.succeed(f"curl -sf -b /tmp/jar {api}/api/v1/downloads/clients")
          assert '"main"' in clients, clients
          machine.succeed(
              f"tr '\\0' '\\n' < /proc/{pid}/environ"
              f" | grep -x DOWNLOAD_CLIENT_NIXOS1_PASSWORD={secrets['client_password']}"
          )

      with subtest("only the listed folders are writable"):
          machine.succeed(f"nsenter -t {pid} -m touch '/srv/media library/x'")
          machine.fail(f"nsenter -t {pid} -m touch /srv/x")
    ''}

    with subtest("the service stops cleanly and keeps its data"):
        machine.succeed("systemctl stop mydia.service")
        result = machine.succeed("systemctl show -P Result mydia.service").strip()
        assert result == "success", result
        machine.succeed("systemctl start mydia.service")
        wait_healthy(machine)
        machine.succeed("mydia-cli user list | grep smoke@test.local")
  '';
}
