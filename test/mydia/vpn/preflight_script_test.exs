defmodule Mydia.Vpn.PreflightScriptTest do
  # Runs docker/vpn-preflight.sh under sh. The environment is passed to the
  # child process only, so nothing here touches this VM's environment.
  use ExUnit.Case, async: true

  @script Path.expand("docker/vpn-preflight.sh")
  @auth_toml "/run/mydia-vpn/auth.toml"

  # Runs `runner` with the script's functions loaded. Paths go in as
  # positional arguments, so a checkout path with spaces or shell
  # metacharacters survives. VPN_AS_MYDIA is `env`, a no-op prefix, so the
  # reads and writes the script does as mydia run as the test user instead of
  # through su-exec.
  defp sh(runner, args, vars \\ []) do
    System.cmd("sh", ["-c", ~s(. "$1" && ) <> runner, "sh", @script | args],
      env: isolated_env([{"VPN_PREFLIGHT_FUNCTIONS_ONLY", "1"}, {"VPN_AS_MYDIA", "env"} | vars])
    )
  end

  # The child inherits this VM's environment, so a MYDIA_VPN_* or
  # MYDIA_TORRENT_* variable set where the suite runs would change what the
  # script decides. Every such variable `vars` does not set is unset (a nil
  # value unsets it in the child only).
  defp isolated_env(vars) do
    set = MapSet.new(vars, fn {name, _value} -> name end)

    inherited =
      for {name, _value} <- System.get_env(),
          String.starts_with?(name, ["MYDIA_VPN_", "MYDIA_TORRENT_", "VPN_"]),
          not MapSet.member?(set, name),
          do: {name, nil}

    inherited ++ vars
  end

  @proxy_auth "mydia:s3cret-pass"

  # gluetun's environment, with the proxy credentials file holding `auth`
  # (nil: no file).
  defp gluetun_env(vars, settings \\ "/nonexistent/settings.env", auth \\ @proxy_auth) do
    auth_file =
      Path.join(System.tmp_dir!(), "mydia-proxyauth-#{System.unique_integer([:positive])}")

    if auth, do: File.write!(auth_file, auth <> "\n")

    try do
      {out, 0} =
        sh(
          ~s(invalid=0; proxy_auth_file="$4"; read_ports "$3"; run_with_gluetun_env "$2" "$3"),
          [System.find_executable("env"), settings, auth_file],
          vars
        )

      String.split(out, "\n")
    after
      File.rm(auth_file)
    end
  end

  defp settings_file(dir, content) do
    path = Path.join(dir, "settings.env")
    File.write!(path, content)
    path
  end

  # The value gluetun sees: under `env -i` the last occurrence wins.
  defp last_value(lines, key) do
    prefix = key <> "="

    lines
    |> Enum.filter(&String.starts_with?(&1, prefix))
    |> List.last()
    |> case do
      nil -> nil
      line -> String.replace_prefix(line, prefix, "")
    end
  end

  describe "run_with_gluetun_env" do
    test "passes values with spaces and glob characters unchanged" do
      lines =
        gluetun_env([
          {"MYDIA_VPN_SERVICE_PROVIDER", "private internet access"},
          {"MYDIA_VPN_SERVER_CITIES", "New York,Los Angeles"},
          {"MYDIA_VPN_SERVER_HOSTNAMES", "*.example"}
        ])

      assert "SERVER_CITIES=New York,Los Angeles" in lines
      assert "SERVER_HOSTNAMES=*.example" in lines
      assert "VPN_SERVICE_PROVIDER=private internet access" in lines
    end

    test "Mydia's reserved values win over user ones" do
      lines =
        gluetun_env([
          {"MYDIA_VPN_SERVICE_PROVIDER", "mullvad"},
          {"MYDIA_VPN_DNS_SERVER", "off"},
          {"MYDIA_VPN_HTTP_CONTROL_SERVER_AUTH_CONFIG_FILEPATH", "/tmp/evil.toml"},
          {"MYDIA_VPN_HTTP_CONTROL_SERVER_AUTH_DEFAULT_ROLE", ~s({"auth":"none"})},
          {"MYDIA_VPN_DNS_KEEP_NAMESERVER", "on"},
          {"MYDIA_VPN_DNS_RESOLV_CONF_PATH", "/etc/resolv.conf"}
        ])

      assert last_value(lines, "DNS_SERVER") == "on"
      assert last_value(lines, "HTTP_CONTROL_SERVER_AUTH_CONFIG_FILEPATH") == @auth_toml
      assert last_value(lines, "HTTP_CONTROL_SERVER_AUTH_DEFAULT_ROLE") == "{}"
      # gluetun shares the container's filesystem, so it must never write the
      # container's resolv.conf (vendor/gluetun/patches/0001), and its
      # resolver must run, since the kill switch sends all DNS to it.
      assert last_value(lines, "DNS_RESOLV_CONF_PATH") == "/run/mydia-vpn/resolv.conf"
      assert last_value(lines, "DNS_KEEP_NAMESERVER") == "off"
    end

    @tag :tmp_dir
    test "enters the namespace with nsenter, never ip netns exec", %{tmp_dir: dir} do
      nsenter = Path.join(dir, "nsenter")
      File.write!(nsenter, "#!/bin/sh\necho \"nsenter $*\"\n")
      File.chmod!(nsenter, 0o755)

      {out, 0} =
        sh(
          ~s(invalid=0; read_ports /nonexistent; run_with_gluetun_env /bin/gluetun /nonexistent /proc/7/ns/net),
          [],
          [{"PATH", dir <> ":" <> System.get_env("PATH")}]
        )

      assert out == "nsenter --net=/proc/7/ns/net /bin/gluetun\n"
    end

    # Inside the netns, gluetun's firewall is what keeps its own root traffic
    # (the proxy, DNS over TLS) off the pasta link while the tunnel is down.
    @tag :tmp_dir
    test "gluetun's firewall is always on, whatever the operator sets", %{tmp_dir: dir} do
      path =
        settings_file(dir, """
        VPN_ENABLED=true
        FIREWALL_ENABLED_DISABLING_IT_SHOOTS_YOU_IN_YOUR_FOOT=off
        FIREWALL=off
        """)

      for vars <- [
            [],
            [{"MYDIA_VPN_FIREWALL_ENABLED_DISABLING_IT_SHOOTS_YOU_IN_YOUR_FOOT", "off"}],
            [{"MYDIA_VPN_FIREWALL", "off"}],
            [{"MYDIA_VPN_FIREWALL_OUTBOUND_SUBNETS", "0.0.0.0/0"}],
            [{"MYDIA_VPN_FIREWALL_INPUT_PORTS", "1234"}]
          ] do
        lines = gluetun_env(vars, path)

        assert Enum.filter(lines, &String.starts_with?(&1, "FIREWALL")) ==
                 ["FIREWALL_ENABLED_DISABLING_IT_SHOOTS_YOU_IN_YOUR_FOOT=on"],
               inspect(vars)
      end
    end

    # The kill switch lets only root out over pasta's link, so OpenVPN must
    # keep its socket as root; gluetun's default without upstream's image ENV
    # drops it to nonrootuser right after the tunnel comes up.
    test "OpenVPN always runs as root, whatever the operator sets" do
      for vars <- [
            [],
            [{"MYDIA_VPN_OPENVPN_PROCESS_USER", "nonrootuser"}],
            [{"MYDIA_VPN_OPENVPN_ROOT", "no"}]
          ] do
        lines = gluetun_env(vars)

        assert Enum.filter(lines, &String.starts_with?(&1, "OPENVPN_PROCESS_USER=")) ==
                 ["OPENVPN_PROCESS_USER=root"],
               inspect(vars)

        refute Enum.any?(lines, &String.starts_with?(&1, "OPENVPN_ROOT=")), inspect(vars)
      end
    end

    # A port forwarded by hand at the provider must be opened on the tunnel,
    # which gluetun's firewall otherwise drops. Nothing else firewall-related
    # passes, and only a list of ports does.
    test "FIREWALL_VPN_INPUT_PORTS passes when it is a list of ports" do
      for value <- ["51413", "1,65535", "51413,6881,443"] do
        lines =
          gluetun_env([
            {"MYDIA_VPN_FIREWALL_VPN_INPUT_PORTS", value},
            {"MYDIA_VPN_FIREWALL_OUTBOUND_SUBNETS", "0.0.0.0/0"}
          ])

        assert Enum.filter(lines, &String.starts_with?(&1, "FIREWALL")) == [
                 "FIREWALL_VPN_INPUT_PORTS=#{value}",
                 "FIREWALL_ENABLED_DISABLING_IT_SHOOTS_YOU_IN_YOUR_FOOT=on"
               ],
               inspect(value)
      end

      for value <- ["", " ", "0", "65536", "080", "1,,2", "1,", ",1", "1, 2", "1-2", "x", "1\n2"] do
        lines = gluetun_env([{"MYDIA_VPN_FIREWALL_VPN_INPUT_PORTS", value}])

        refute Enum.any?(lines, &String.starts_with?(&1, "FIREWALL_VPN_INPUT_PORTS")),
               inspect(value)
      end
    end

    # pasta forwards the proxy to the outer loopback, the host's under host
    # networking, so it must never run without the generated credentials.
    test "the proxy gets the generated credentials, whatever the operator sets" do
      for vars <- [
            [],
            [{"MYDIA_VPN_HTTPPROXY_USER", "op"}, {"MYDIA_VPN_HTTPPROXY_PASSWORD", "op"}],
            [{"MYDIA_VPN_HTTPPROXY_USER", ""}, {"MYDIA_VPN_HTTPPROXY_PASSWORD", ""}]
          ] do
        lines = gluetun_env(vars)

        assert Enum.filter(lines, &String.starts_with?(&1, "HTTPPROXY_USER=")) ==
                 ["HTTPPROXY_USER=mydia"],
               inspect(vars)

        assert Enum.filter(lines, &String.starts_with?(&1, "HTTPPROXY_PASSWORD=")) ==
                 ["HTTPPROXY_PASSWORD=s3cret-pass"],
               inspect(vars)

        assert last_value(lines, "HTTPPROXY") == "on"
      end
    end

    test "without readable credentials the proxy is off, never open" do
      for auth <- [nil, "", "mydia:", ":pass"] do
        lines = gluetun_env([{"MYDIA_VPN_HTTPPROXY", "on"}], "/nonexistent/settings.env", auth)

        assert Enum.filter(lines, &String.starts_with?(&1, "HTTPPROXY=")) == ["HTTPPROXY=off"],
               inspect(auth)

        refute Enum.any?(lines, &String.starts_with?(&1, "HTTPPROXY_USER=")), inspect(auth)
        refute Enum.any?(lines, &String.starts_with?(&1, "HTTPPROXY_PASSWORD=")), inspect(auth)
      end
    end

    # gluetun dereferences nil without these; upstream's image sets them as ENV.
    test "refreshes the server list daily unless the operator overrides it" do
      assert last_value(gluetun_env([]), "UPDATER_PERIOD") == "24h"

      assert last_value(gluetun_env([{"MYDIA_VPN_UPDATER_PERIOD", "0"}]), "UPDATER_PERIOD") ==
               "0"
    end

    # The startup health check runs before gluetun's DNS server, so its
    # targets must need no lookup inside the namespace.
    test "health-checks addresses, not hostnames, unless the operator overrides it" do
      assert last_value(gluetun_env([]), "HEALTH_TARGET_ADDRESSES") ==
               "1.1.1.1:443,8.8.8.8:443"

      assert last_value(
               gluetun_env([{"MYDIA_VPN_HEALTH_TARGET_ADDRESSES", "9.9.9.9:443"}]),
               "HEALTH_TARGET_ADDRESSES"
             ) == "9.9.9.9:443"
    end

    test "sets the pprof rates gluetun has no code default for" do
      lines = gluetun_env([{"MYDIA_VPN_SERVICE_PROVIDER", "mullvad"}])

      assert last_value(lines, "PPROF_BLOCK_PROFILE_RATE") == "0"
      assert last_value(lines, "PPROF_MUTEX_PROFILE_RATE") == "0"
    end

    test "the operator can override the pprof rates" do
      lines =
        gluetun_env([
          {"MYDIA_VPN_SERVICE_PROVIDER", "mullvad"},
          {"MYDIA_VPN_PPROF_BLOCK_PROFILE_RATE", "5"}
        ])

      assert last_value(lines, "PPROF_BLOCK_PROFILE_RATE") == "5"
    end

    test "a blank pprof rate keeps the 0 default" do
      lines =
        gluetun_env([
          {"MYDIA_VPN_SERVICE_PROVIDER", "mullvad"},
          {"MYDIA_VPN_PPROF_BLOCK_PROFILE_RATE", ""},
          {"MYDIA_VPN_PPROF_MUTEX_PROFILE_RATE", "  "}
        ])

      assert last_value(lines, "PPROF_BLOCK_PROFILE_RATE") == "0"
      assert last_value(lines, "PPROF_MUTEX_PROFILE_RATE") == "0"
    end

    test "a line inside a multi-line value is not taken for a variable" do
      out =
        [
          {"MYDIA_VPN_SERVICE_PROVIDER", "mullvad"},
          {"MYDIA_VPN_NOTE", "first\nMYDIA_VPN_INJECTED=1"}
        ]
        |> gluetun_env()
        |> Enum.join("\n")

      assert out =~ "NOTE=first\nMYDIA_VPN_INJECTED=1\n"
      refute "INJECTED=1" in String.split(out, "\n")
    end

    @tag :tmp_dir
    test "passes allowlisted file keys byte for byte and drops the rest", %{tmp_dir: dir} do
      path =
        settings_file(dir, """
        VPN_ENABLED=true
        VPN_SERVICE_PROVIDER=mullvad
        OPENVPN_PASSWORD=p=q $x 'y"
        FIREWALL=off
        """)

      lines = gluetun_env([], path)
      assert "VPN_SERVICE_PROVIDER=mullvad" in lines
      assert ~s(OPENVPN_PASSWORD=p=q $x 'y") in lines
      refute "FIREWALL=off" in lines
      refute Enum.any?(lines, &String.starts_with?(&1, "VPN_ENABLED="))
    end

    @tag :tmp_dir
    test "env beats the file", %{tmp_dir: dir} do
      path = settings_file(dir, "VPN_ENABLED=true\nSERVER_COUNTRIES=Germany\n")
      lines = gluetun_env([{"MYDIA_VPN_SERVER_COUNTRIES", "Canada"}], path)
      assert last_value(lines, "SERVER_COUNTRIES") == "Canada"
    end

    @tag :tmp_dir
    test "a blank env value does not override the file", %{tmp_dir: dir} do
      path =
        settings_file(dir, "VPN_ENABLED=true\nVPN_SERVICE_PROVIDER=mullvad\nSERVER_CITIES=Oslo\n")

      lines =
        gluetun_env(
          [{"MYDIA_VPN_SERVICE_PROVIDER", " \t"}, {"MYDIA_VPN_SERVER_CITIES", " "}],
          path
        )

      assert last_value(lines, "VPN_SERVICE_PROVIDER") == "mullvad"
      assert last_value(lines, "SERVER_CITIES") == "Oslo"
    end
  end

  describe "read_settings_file" do
    @describetag :tmp_dir

    defp read_settings(path) do
      {out, 0} =
        sh(
          ~s(read_settings_file "$2" && printf '%s|%s|%s' "$settings_enabled" "$dropped" "$invalid"),
          [path]
        )

      out
    end

    test "reports dropped keys once each and the enable switch", %{tmp_dir: dir} do
      path = settings_file(dir, "VPN_ENABLED=true\nFIREWALL=off\nDNS_SERVER=off\nFIREWALL=x\n")
      assert read_settings(path) == "true|FIREWALL,DNS_SERVER|0"
    end

    test "a line that is not a key is counted, never echoed", %{tmp_dir: dir} do
      path = settings_file(dir, "root:$6$abc:19000:0:::\nlower=1\nnoequals\nVPN_ENABLED=false\n")
      assert read_settings(path) == "false||3"
    end

    test "a missing file disables the VPN", %{tmp_dir: dir} do
      assert read_settings(Path.join(dir, "absent")) == "false||0"
    end

    test "a last line without a newline still counts", %{tmp_dir: dir} do
      assert read_settings(settings_file(dir, "VPN_ENABLED=true")) == "true||0"
    end
  end

  describe "snapshot_settings" do
    @describetag :tmp_dir

    test "copies the file and prints its sha256", %{tmp_dir: dir} do
      src = settings_file(dir, "VPN_ENABLED=true\n")
      snap = Path.join(dir, "snap")
      {out, 0} = sh(~s(snapshot_settings "$2" "$3"), [src, snap])

      assert out == :crypto.hash(:sha256, "VPN_ENABLED=true\n") |> Base.encode16(case: :lower)
      assert File.read!(snap) == "VPN_ENABLED=true\n"
    end

    test "prints none and leaves an empty snapshot for a missing file", %{tmp_dir: dir} do
      snap = Path.join(dir, "snap")
      File.write!(snap, "VPN_ENABLED=true\n")
      {out, 0} = sh(~s(snapshot_settings "$2" "$3"), [Path.join(dir, "absent"), snap])

      assert out == "none"
      assert File.read!(snap) == ""
    end
  end

  describe "write_auth_toml" do
    @describetag :tmp_dir

    test "writes one apikey role limited to the three read routes", %{tmp_dir: dir} do
      path = Path.join(dir, "auth.toml")
      {_, 0} = sh(~s(write_auth_toml "$2" "$3"), [path, "k3y"])

      assert File.read!(path) == """
             [[roles]]
             name = "mydia"
             auth = "apikey"
             apikey = "k3y"
             routes = ["GET /v1/vpn/status", "GET /v1/publicip/ip", "GET /v1/portforward"]
             """

      assert Bitwise.band(File.stat!(path).mode, 0o777) == 0o600
    end
  end

  describe "write_proxy_auth" do
    @describetag :tmp_dir

    test "writes one random credential twice: root's copy and Mydia's, mode 400",
         %{tmp_dir: dir} do
      root = Path.join(dir, "root-proxyauth")
      write = fn -> sh(~s(proxy_auth_file="$2"; dir="$3"; write_proxy_auth), [root, dir]) end

      {_, 0} = write.()
      first = File.read!(root)

      assert [_, password] = Regex.run(~r/\Amydia:([A-Za-z0-9]{20,})\n\z/, first)
      assert File.read!(Path.join(dir, "proxyauth")) == first
      assert Bitwise.band(File.stat!(root).mode, 0o777) == 0o600
      assert Bitwise.band(File.stat!(Path.join(dir, "proxyauth")).mode, 0o777) == 0o400

      # A new boot, a new password, even over Mydia's read-only copy.
      {_, 0} = write.()
      refute File.read!(root) =~ password
      assert File.read!(Path.join(dir, "proxyauth")) == File.read!(root)
    end
  end

  describe "write_loop_status" do
    @describetag :tmp_dir

    test "writes the hash and dropped keys", %{tmp_dir: dir} do
      path = Path.join(dir, "loop-status")
      {_, 0} = sh(~s(write_loop_status "$2" abc "FIREWALL,DNS_SERVER"), [path])
      assert File.read!(path) == "hash=abc\ndropped=FIREWALL,DNS_SERVER\n"
      assert Bitwise.band(File.stat!(path).mode, 0o777) == 0o644
    end

    test "adds the invalid count only when nonzero", %{tmp_dir: dir} do
      path = Path.join(dir, "loop-status")
      {_, 0} = sh(~s(write_loop_status "$2" none "" 0), [path])
      assert File.read!(path) == "hash=none\ndropped=\n"

      {_, 0} = sh(~s(write_loop_status "$2" none "" 3), [path])
      assert File.read!(path) == "hash=none\ndropped=\ninvalid=3\n"
    end
  end

  describe "vpn_wanted" do
    defp wanted(enabled, vars) do
      {out, 0} = sh(~s(vpn_wanted "$2"), [enabled], vars)
      out
    end

    test "the file or a non-blank env provider turns the VPN on" do
      assert wanted("true", []) == "1"
      assert wanted("false", [{"MYDIA_VPN_SERVICE_PROVIDER", "mullvad"}]) == "1"
      assert wanted("false", []) == "0"
      assert wanted("false", [{"MYDIA_VPN_SERVICE_PROVIDER", "  \t "}]) == "0"
    end
  end

  describe "loop_action" do
    defp action(running, wanted, started_hash, hash) do
      {out, 0} = sh(~s(loop_action "$2" "$3" "$4" "$5"), [running, wanted, started_hash, hash])
      out
    end

    test "starts, restarts on a new hash, stops, or idles" do
      assert action("0", "1", "", "a") == "start"
      assert action("1", "1", "a", "a") == "none"
      assert action("1", "1", "a", "b") == "restart"
      assert action("1", "0", "a", "b") == "stop"
      assert action("0", "0", "", "a") == "none"
    end
  end

  describe "vpn_provider" do
    @describetag :tmp_dir

    defp provider(settings, vars) do
      {out, 0} = sh(~s(vpn_provider "$2"), [settings], vars)
      out
    end

    test "a non-blank env provider wins, else the file's last line", %{tmp_dir: dir} do
      path =
        settings_file(
          dir,
          "VPN_SERVICE_PROVIDER=mullvad\nVPN_SERVICE_PROVIDER=private internet access\n"
        )

      assert provider(path, []) == "private internet access"
      assert provider(path, [{"MYDIA_VPN_SERVICE_PROVIDER", "surfshark"}]) == "surfshark"
      assert provider(path, [{"MYDIA_VPN_SERVICE_PROVIDER", "  "}]) == "private internet access"
      assert provider(Path.join(dir, "missing"), []) == ""
      assert provider(path, [{"MYDIA_VPN_SERVICE_PROVIDER", "PIA"}]) == "private internet access"
      assert provider(path, [{"MYDIA_VPN_SERVICE_PROVIDER", "Mullvad"}]) == "mullvad"
    end
  end

  describe "servers_update_due" do
    @describetag :tmp_dir

    defp due(stamp, provider, now) do
      {out, 0} = sh(~s(servers_update_due "$2" "$3" "$4"), [stamp, provider, to_string(now)])
      out
    end

    test "refreshes daily after a success, hourly after a failure", %{tmp_dir: dir} do
      stamp = Path.join(dir, "servers-updated")
      pia = "private internet access"

      assert due(stamp, pia, 1_000) == "1"

      File.write!(stamp, "1000 ok #{pia}\n")
      assert due(stamp, pia, 1_000 + 86_399) == "0"
      assert due(stamp, pia, 1_000 + 86_400) == "1"
      assert due(stamp, "mullvad", 1_001) == "1"

      File.write!(stamp, "1000 failed #{pia}\n")
      assert due(stamp, pia, 1_000 + 3_599) == "0"
      assert due(stamp, pia, 1_000 + 3_600) == "1"

      File.write!(stamp, "garbage\n")
      assert due(stamp, pia, 1_000) == "1"
    end

    test "never for providers without an updater it can run", %{tmp_dir: dir} do
      stamp = Path.join(dir, "servers-updated")
      assert due(stamp, "", 1_000) == "0"
      assert due(stamp, "custom", 1_000) == "0"
      assert due(stamp, "protonvpn", 1_000) == "0"
    end
  end

  describe "update_servers" do
    @describetag :tmp_dir

    # A stand-in for gluetun that prints its arguments and exits with `exit_code`.
    defp fake_gluetun(dir, exit_code) do
      bin = Path.join(dir, "gluetun")
      File.write!(bin, "#!/bin/sh\necho \"fake gluetun $*\"\nexit #{exit_code}\n")
      File.chmod!(bin, 0o755)
      bin
    end

    defp update(dir, bin, provider) do
      runner =
        ~s(gluetun_bin="$2"; dir="$3"; run="$3"; log="$3/gluetun.log"; pasta_log="$3/pasta.log"; ) <>
          ~s(servers_stamp="$3/servers-updated"; servers_json="$3/servers.json"; ) <>
          ~s(hash=h; dropped=; invalid=0; ) <>
          ~s(update_servers "$4")

      {_, 0} = sh(runner, [bin, dir, provider])
      :ok
    end

    test "runs gluetun's updater for the provider and stamps the result", %{tmp_dir: dir} do
      update(dir, fake_gluetun(dir, 0), "private internet access")

      log = File.read!(Path.join(dir, "gluetun.log"))
      assert log =~ "fake gluetun update -enduser -providers private internet access"
      assert File.read!(Path.join(dir, "loop-status")) =~ "hash=h"

      assert [_now, "ok", "private", "internet", "access"] =
               dir |> Path.join("servers-updated") |> File.read!() |> String.split()

      # Fresh now, so a restart does not run it again.
      File.rm!(Path.join(dir, "gluetun.log"))
      update(dir, fake_gluetun(dir, 0), "private internet access")
      refute File.exists?(Path.join(dir, "gluetun.log"))
    end

    test "a failed refresh is logged and stamped, never fatal", %{tmp_dir: dir} do
      File.write!(Path.join(dir, "servers.json"), "previous list")
      bin = Path.join(dir, "gluetun")

      # Truncates the list, as gluetun's writer does, then fails.
      File.write!(bin, "#!/bin/sh\n: > \"$(dirname \"$0\")/servers.json\"\nexit 1\n")
      File.chmod!(bin, 0o755)
      update(dir, bin, "mullvad")

      assert File.read!(Path.join(dir, "servers.json")) == "previous list"
      refute File.exists?(Path.join(dir, "servers.json.bak"))

      assert File.read!(Path.join(dir, "gluetun.log")) =~ "Server list refresh failed"

      assert [_now, "failed", "mullvad"] =
               dir |> Path.join("servers-updated") |> File.read!() |> String.split()
    end
  end

  describe "update_servers without a backup" do
    @describetag :tmp_dir

    test "skips the refresh and leaves the list alone", %{tmp_dir: dir} do
      work = Path.join(dir, "work")
      File.mkdir_p!(work)
      File.write!(Path.join(work, "servers.json"), "good list")
      bin = Path.join(dir, "gluetun")
      File.write!(bin, "#!/bin/sh\necho ran >> \"$1.ran\"\nexit 1\n")
      File.chmod!(bin, 0o755)
      # A failing cp, like one a full disk stops partway, leaving a partial copy.
      runner =
        ~s(gluetun_bin="$2"; dir="$3"; run="$3"; log="$3/gluetun.log"; pasta_log="$3/pasta.log"; ) <>
          ~s(servers_stamp="$3/servers-updated"; servers_json="$4/servers.json"; ) <>
          ~s(hash=h; dropped=; invalid=0; ) <>
          ~s(cp\(\) { printf partial > "$3"; return 1; }; update_servers mullvad)

      {_, 0} = sh(runner, [bin, dir, work])

      assert File.read!(Path.join(work, "servers.json")) == "good list"
      assert File.read!(Path.join(dir, "gluetun.log")) =~ "Could not back up the server list"
      refute File.exists?(Path.join(dir, "update.log"))
      refute File.exists?(Path.join(work, "servers.json.bak"))

      assert [_now, "failed", "mullvad"] =
               dir |> Path.join("servers-updated") |> File.read!() |> String.split()
    end
  end

  describe "restore_servers and persist_servers" do
    @describetag :tmp_dir

    defp servers(dir, fun) do
      {_, 0} =
        sh(~s(dir="$2"; servers_json="$2/work/servers.json"; #{fun}), [dir])

      :ok
    end

    test "a new container starts from the list in the config dir", %{tmp_dir: dir} do
      File.write!(Path.join(dir, "servers.json"), ~s({\n  "version": 1\n}\n))

      servers(dir, "restore_servers")

      assert File.read!(Path.join(dir, "work/servers.json")) == ~s({\n  "version": 1\n}\n)
    end

    test "an existing whole working copy is kept, and nothing persisted is a no-op", %{
      tmp_dir: dir
    } do
      File.mkdir_p!(Path.join(dir, "work"))
      File.write!(Path.join(dir, "work/servers.json"), ~s({\n  "newer": 1\n}\n))
      File.write!(Path.join(dir, "servers.json"), ~s({\n  "older": 1\n}\n))

      servers(dir, "restore_servers")
      assert File.read!(Path.join(dir, "work/servers.json")) == ~s({\n  "newer": 1\n}\n)

      File.rm!(Path.join(dir, "work/servers.json"))
      File.rm!(Path.join(dir, "servers.json"))
      servers(dir, "restore_servers")
      refute File.exists?(Path.join(dir, "work/servers.json"))
    end

    test "a truncated working copy is replaced by the persisted list", %{tmp_dir: dir} do
      File.mkdir_p!(Path.join(dir, "work"))
      # Cut right after an inner object's closing brace.
      File.write!(
        Path.join(dir, "work/servers.json"),
        ~s({\n  "version": 1,\n  "private internet access": {\n    "version": 1,\n    "timestamp": 0\n  }\n)
      )

      File.write!(Path.join(dir, "servers.json"), ~s({\n  "version": 1\n}\n))

      servers(dir, "restore_servers")

      assert File.read!(Path.join(dir, "work/servers.json")) == ~s({\n  "version": 1\n}\n)
    end

    test "a truncated list is never restored or persisted", %{tmp_dir: dir} do
      File.mkdir_p!(Path.join(dir, "work"))
      File.write!(Path.join(dir, "work/servers.json"), ~s({"cut":))
      File.write!(Path.join(dir, "servers.json"), ~s({"also cut))

      servers(dir, "restore_servers")
      refute File.exists?(Path.join(dir, "work/servers.json"))

      File.write!(Path.join(dir, "work/servers.json"), ~s({"cut":))
      servers(dir, "persist_servers")
      assert File.read!(Path.join(dir, "servers.json")) == ~s({"also cut)
    end

    test "persist copies the working list back to the config dir", %{tmp_dir: dir} do
      File.mkdir_p!(Path.join(dir, "work"))
      File.write!(Path.join(dir, "work/servers.json"), ~s({\n  "fresh": 1\n}\n))

      servers(dir, "persist_servers")

      assert File.read!(Path.join(dir, "servers.json")) == ~s({\n  "fresh": 1\n}\n)
    end
  end

  describe "rotate_log" do
    @describetag :tmp_dir

    defp rotate(log, max) do
      {_, 0} = sh(~s(rotate_log "$2" "$3"), [log, Integer.to_string(max)])
      :ok
    end

    test "moves a log over the limit aside, replacing the previous one", %{tmp_dir: dir} do
      log = Path.join(dir, "gluetun.log")
      File.write!(log <> ".1", "older")
      File.write!(log, String.duplicate("x", 11))

      rotate(log, 10)

      refute File.exists?(log)
      assert File.read!(log <> ".1") == String.duplicate("x", 11)
    end

    test "leaves a log within the limit, or a missing one, alone", %{tmp_dir: dir} do
      log = Path.join(dir, "gluetun.log")
      rotate(log, 10)
      refute File.exists?(log <> ".1")

      File.write!(log, "short")
      rotate(log, 10)
      assert File.read!(log) == "short"
      refute File.exists?(log <> ".1")
    end
  end

  describe "killswitch_rules" do
    defp rules do
      {out, 0} = sh("killswitch_rules", [])
      out
    end

    test "drops everything but loopback, the tunnel and root on the pasta link" do
      out = rules()
      lines = out |> String.split("\n") |> Enum.map(&String.trim/1)

      assert out =~ "table inet mydia_vpn"
      assert length(Regex.scan(~r/policy drop;/, out)) == 2
      assert ~s(oifname "lo" accept) in lines
      assert ~s(oifname "tun*" accept) in lines
      assert ~s(oifname "wg*" accept) in lines
      assert "meta skuid 0 accept" in lines
      assert "meta mark 0x0000ca6c accept" in lines
      assert ~s(iifname "lo" accept) in lines
      assert "ct state established,related accept" in lines
      assert ~s(iifname "tun*" ct state new accept) in lines
      assert ~s(iifname "wg*" ct state new accept) in lines

      nd = "icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert, nd-router-advert } accept"
      assert Enum.count(lines, &(&1 == nd)) == 2
    end

    # The namespace shares the container's /etc/resolv.conf, so every query
    # is rewritten to gluetun's resolver, gluetun's own lookups included
    # (under host networking resolv.conf names 127.0.0.53, which nothing
    # serves in the namespace), except root's queries routed out the tunnel:
    # gluetun's resolver forwarding upstream. The filter accepts exactly the
    # rewritten ones, which it still sees on the interface they were first
    # routed to.
    test "sends every DNS query but gluetun's tunneled upstream to gluetun's resolver" do
      lines = rules() |> String.split("\n") |> Enum.map(&String.trim/1)

      assert "type nat hook output priority dstnat; policy accept;" in lines
      assert ~s(meta skuid 0 oifname "tun*" return) in lines
      assert ~s(meta skuid 0 oifname "wg*" return) in lines
      # Root's other queries (gluetun's health check, public IP lookup) are
      # rewritten like everyone's.
      refute "meta skuid 0 return" in lines

      assert Enum.find_index(lines, &(&1 == ~s(meta skuid 0 oifname "tun*" return))) <
               Enum.find_index(
                 lines,
                 &(&1 == "meta nfproto ipv4 udp dport 53 dnat ip to 127.0.0.1:53")
               )

      assert "meta nfproto ipv4 udp dport 53 dnat ip to 127.0.0.1:53" in lines
      assert "meta nfproto ipv4 tcp dport 53 dnat ip to 127.0.0.1:53" in lines

      accept = "ip daddr 127.0.0.1 meta l4proto { tcp, udp } th dport 53 ct status dnat accept"
      assert accept in lines
      # Before the root rule, inside the output filter chain.
      assert Enum.find_index(lines, &(&1 == accept)) <
               Enum.find_index(lines, &(&1 == "meta skuid 0 accept"))

      assert Enum.find_index(lines, &(&1 == accept)) <
               Enum.find_index(lines, &(&1 == "chain dns {"))
    end

    test "also opens MYDIA_VPN_VPN_INTERFACE when it is not tun* or wg*" do
      iface_lines = fn vars ->
        {out, 0} = sh("killswitch_rules", [], vars)

        out
        |> String.split("\n")
        |> Enum.map(&String.trim/1)
        |> Enum.filter(&(&1 =~ ~r/^(oif|iif)name "/))
        |> Enum.reject(&(&1 =~ ~s("lo")))
      end

      assert iface_lines.([{"MYDIA_VPN_VPN_INTERFACE", "vpn7"}]) == [
               ~s(oifname "tun*" accept),
               ~s(oifname "wg*" accept),
               ~s(oifname "vpn7" accept),
               ~s(iifname "tun*" ct state new accept),
               ~s(iifname "wg*" ct state new accept),
               ~s(iifname "vpn7" ct state new accept)
             ]

      default = iface_lines.([])
      assert length(default) == 4

      # Already covered, or not a plain interface name: never written.
      for name <- [
            "tun1",
            "wg0",
            "  ",
            ~s(x" accept),
            "eth0; flush",
            "a23456789012345X",
            "mydia0"
          ] do
        assert iface_lines.([{"MYDIA_VPN_VPN_INTERFACE", name}]) == default, inspect(name)
      end
    end

    test "is one inet table, never a family-specific one, and names no pasta interface" do
      out = rules()
      refute out =~ ~r/table ip6? /
      refute out =~ ~r/(oif|iif)name "(eth|br|en)/
      # Reloading replaces the table in one transaction.
      assert out =~ "delete table inet mydia_vpn\ntable inet mydia_vpn {"
    end
  end

  describe "pasta_args" do
    @pasta_prefix "--config-net --netns /proc/42/ns/net --no-netns-quit -I mydia0 --no-map-gw " <>
                    "--host-lo-to-ns-lo --runas 0 -f -u none -T none -U none "

    test "forwards only the three loopback ports, nothing automatic" do
      {out, 0} = sh(~s(netns_path=/proc/42/ns/net; pasta_args 47800 47801 3030), [])

      # --host-lo-to-ns-lo and --runas 0 were found missing by
      # docker/vpn-netns-e2e.sh: without the first every forward lands on the
      # namespace's interface address and is refused; without the second
      # pasta drops to nobody and cannot join the namespace. The namespace is
      # the root holder's /proc path, which pasta must not watch to quit.
      assert out ==
               @pasta_prefix <> "-t 127.0.0.1/47800 -t 127.0.0.1/47801 -t 127.0.0.1/3030"

      refute out =~ "0.0.0.0"
    end

    # With torrents direct, rqbit listens on its API port in the container's
    # own namespace, so pasta must leave that port alone.
    test "forwards rqbit's API port only while torrents are tunneled" do
      prefix = @pasta_prefix <> "-t 127.0.0.1/47800 -t 127.0.0.1/47801"

      args = fn tunneled ->
        sh(~s(netns_path=/proc/42/ns/net; pasta_args 47800 47801 3030 #{tunneled}), [])
      end

      assert args.(1) == {prefix <> " -t 127.0.0.1/3030", 0}
      assert args.(0) == {prefix, 0}
    end

    # pasta would otherwise copy the outer interface's name, and a host whose
    # default route is a tun*/wg* device would hand the link a name the kill
    # switch accepts for everyone.
    test "names the link mydia0, which no tunnel glob matches" do
      {name, 0} = sh(~s(printf '%s' "$pasta_ifname"), [])
      assert name == "mydia0"

      {out, 0} = sh(~s(netns_path=/proc/42/ns/net; pasta_args 1 2 3), [])
      assert out =~ " -I mydia0 "

      refute String.starts_with?(name, ["tun", "wg"])
    end
  end

  describe "reap_child" do
    @describetag :tmp_dir

    # The writer the loop starts opens the FIFO for reading; if the child
    # exits before the writer reaches that open, nothing would ever hand it
    # an EOF, and an unbounded wait would hang the loop.
    test "a writer that never finishes is killed after a bounded wait", %{tmp_dir: dir} do
      runner = ~S"""
      mkfifo "$2/f"; sleep 60 & w=$!; true & c=$!
      start=$(date +%s); reap_child "$c" "$w" "$2/f"
      printf '%s ' "$(($(date +%s) - start))"; alive "$w" && echo alive || echo gone
      """

      {out, 0} = sh(runner, [dir])
      [secs, state] = String.split(out)
      assert state == "gone"
      assert String.to_integer(secs) in 4..8
    end

    test "a writer that reads the FIFO is reaped as soon as it sees EOF", %{tmp_dir: dir} do
      runner = ~S"""
      mkfifo "$2/f"; cat < "$2/f" > /dev/null & w=$!; true & c=$!
      start=$(date +%s); reap_child "$c" "$w" "$2/f"; echo "$(($(date +%s) - start))"
      """

      {out, 0} = sh(runner, [dir])
      assert String.to_integer(String.trim(out)) <= 1
    end
  end

  describe "port_conflict" do
    defp conflict(args) do
      {out, 0} = sh("port_conflict #{args}", [])
      out
    end

    test "is empty when every port the VPN forwards is distinct" do
      assert conflict("47800 47801 3030 1") == ""
    end

    test "names the clash between control and proxy" do
      assert conflict("47800 47800 3030 1") ==
               "the control port and the proxy port are both 47800"
    end

    test "counts the API port only while torrents are tunneled" do
      assert conflict("47800 47801 47800 1") =~ "control port and the built-in client's API port"
      assert conflict("47800 47801 47801 1") =~ "proxy port and the built-in client's API port"
      assert conflict("47800 47801 47801 0") == ""
    end
  end

  describe "ports" do
    @describetag :tmp_dir

    defp ports(settings, vars \\ []) do
      {out, 0} =
        sh(
          ~s(invalid=0; read_ports "$2"; printf '%s %s %s %s' "$control_port" "$proxy_port" "$api_port" "$invalid"),
          [settings],
          vars
        )

      out
    end

    test "default to 47800, 47801 and 3030", %{tmp_dir: dir} do
      assert ports(Path.join(dir, "absent")) == "47800 47801 3030 0"
    end

    test "come from the file, with the env winning", %{tmp_dir: dir} do
      path = settings_file(dir, "CONTROL_PORT=50000\nPROXY_PORT=50010\nAPI_PORT=50020\n")
      assert ports(path) == "50000 50010 50020 0"

      assert ports(path, [
               {"MYDIA_VPN_CONTROL_PORT", "50001"},
               {"MYDIA_VPN_PROXY_PORT", "50011"}
             ]) == "50001 50011 50020 0"

      assert ports(path, [{"MYDIA_VPN_CONTROL_PORT", "  "}]) == "50000 50010 50020 0"
    end

    # Mydia's VpnEnv trims these, and leaves them out of the settings file
    # when set, so the loop must read " 50001 " as 50001 too.
    test "env values are trimmed as Mydia trims them", %{tmp_dir: dir} do
      assert ports(Path.join(dir, "absent"), [
               {"MYDIA_VPN_CONTROL_PORT", " 50001 "},
               {"MYDIA_VPN_PROXY_PORT", "\t50011\n"}
             ]) == "50001 50011 3030 0"

      assert ports(Path.join(dir, "absent"), [{"MYDIA_VPN_PROXY_PORT", " 5 0 "}]) ==
               "47800 47801 3030 1"
    end

    test "a value that is not a port falls back and counts as invalid", %{tmp_dir: dir} do
      assert ports(settings_file(dir, "PROXY_PORT=70000\n")) == "47800 47801 3030 1"

      assert ports(settings_file(dir, "CONTROL_PORT=0\nPROXY_PORT=x\nAPI_PORT=08080\n")) ==
               "47800 47801 3030 3"

      assert ports(Path.join(dir, "absent"), [{"MYDIA_VPN_CONTROL_PORT", "99999999999999999999"}]) ==
               "47800 47801 3030 1"
    end

    test "TUNNEL_TORRENTS is 0 only when the file says 0, as Mydia defaults to on", %{
      tmp_dir: dir
    } do
      tunnel = fn settings ->
        {out, 0} = sh(~s(invalid=0; read_ports "$2"; printf '%s' "$tunnel_torrents"), [settings])
        out
      end

      assert tunnel.(Path.join(dir, "absent")) == "1"
      assert tunnel.(settings_file(dir, "VPN_ENABLED=true\n")) == "1"
      assert tunnel.(settings_file(dir, "TUNNEL_TORRENTS=1\n")) == "1"
      assert tunnel.(settings_file(dir, "TUNNEL_TORRENTS=0\n")) == "0"
      assert tunnel.(settings_file(dir, "TUNNEL_TORRENTS=0\nTUNNEL_TORRENTS=1\n")) == "1"
    end

    test "reach gluetun only as its listen addresses", %{tmp_dir: dir} do
      path =
        settings_file(dir, "VPN_ENABLED=true\nCONTROL_PORT=50000\nPROXY_PORT=50010\nAPI_PORT=1\n")

      lines =
        gluetun_env(
          [{"MYDIA_VPN_CONTROL_PORT", "50001"}, {"MYDIA_VPN_TUNNEL_TORRENTS", "0"}],
          path
        )

      assert last_value(lines, "HTTP_CONTROL_SERVER_ADDRESS") == "127.0.0.1:50001"
      assert last_value(lines, "HTTPPROXY_LISTENING_ADDRESS") == "127.0.0.1:50010"

      for prefix <- ~w(CONTROL_PORT= PROXY_PORT= API_PORT= SPLIT_TUNNEL_GID= TUNNEL_TORRENTS=) do
        refute Enum.any?(lines, &String.starts_with?(&1, prefix)), prefix
      end
    end
  end

  describe "supervise" do
    @describetag :tmp_dir

    # Stand-ins for vpn-netns-hold, nsenter, ip, nft, pasta and gluetun that
    # append what they are asked to do to calls.log. `nsenter --net=PATH
    # cmd...` runs cmd, as the real one does. The holder stub prints a child's
    # pid as the mydia holder's and records both pids. readlink makes the
    # holders' namespace differ from the loop's unless same_ns exists. pasta,
    # gluetun and the holders stay up, logging a TERM, until the stop file
    # appears, so nothing outlives the test. `nft_exit` is nft's exit status.
    defp stubs(dir, nft_exit) do
      bin = Path.join(dir, "bin")
      File.mkdir_p!(bin)
      calls = Path.join(dir, "calls.log")
      stop = Path.join(dir, "stop")

      # The pid file and TERM handler come before the start line, so a test
      # that sees the line can signal the daemon; the ready marker comes
      # after it, so nothing waiting on it runs before the line is logged.
      daemon = fn name ->
        """
        #!/bin/sh
        echo $$ > "#{dir}/#{name}.pid"
        trap 'echo "#{name} stop" >> "#{calls}"; rm -f "#{dir}/#{name}.ready"; exit 0' TERM
        echo "#{name} start $*" >> "#{calls}"
        echo "#{name} diagnostic line"
        : > "#{dir}/#{name}.ready"
        while [ ! -f "#{stop}" ]; do sleep 0.05; done
        """
      end

      # `ip route show default` prints a route once pasta has logged its
      # start, as the real link appears only once pasta runs, unless the
      # noroute file exists. Nothing here ever touches this machine's
      # network.
      stub = %{
        "vpn-netns-hold" => """
        #!/bin/sh
        echo "vpn-netns-hold $*" >> "#{calls}"
        [ ! -f "#{dir}/hold_fails" ] || exit 1
        sh -c 'while [ ! -f "$1" ]; do sleep 0.05; done' sh "#{stop}" &
        echo $! > "#{dir}/mydia_holder.pid"
        echo $$ > "#{dir}/holder.pid"
        echo $!
        while [ ! -f "#{stop}" ]; do sleep 0.05; done
        """,
        "readlink" => """
        #!/bin/sh
        echo "readlink $*" >> "#{calls}"
        if [ "$1" = /proc/self/ns/net ] || [ -f "#{dir}/same_ns" ]; then
          echo 'net:[1]'
        else
          echo 'net:[2]'
        fi
        """,
        "id" => """
        #!/bin/sh
        case "$*" in "-u mydia" | "-g mydia") echo 1000 ;; *) exit 1 ;; esac
        """,
        "nsenter" => """
        #!/bin/sh
        echo "nsenter $*" >> "#{calls}"
        shift
        exec "$@"
        """,
        "ip" => """
        #!/bin/sh
        echo "ip $*" >> "#{calls}"
        if [ "$*" = "route show default" ] && [ -f "#{dir}/pasta.ready" ] &&
          [ ! -f "#{dir}/noroute" ]; then
          echo "default via 192.0.2.1 dev eth0"
        fi
        exit 0
        """,
        "nft" => """
        #!/bin/sh
        cat > /dev/null
        echo "nft $*" >> "#{calls}"
        exit #{nft_exit}
        """,
        "pasta" => daemon.("pasta"),
        "gluetun" => daemon.("gluetun")
      }

      for {name, body} <- stub do
        path = Path.join(bin, name)
        File.write!(path, body)
        File.chmod!(path, 0o755)
      end

      bin
    end

    # Runs supervise in the background with every sleep cut to 50ms, until
    # the stop file appears. Returns the task to stop with stop_supervise/2.
    defp start_supervise(dir, settings, nft_exit \\ 0) do
      bin = stubs(dir, nft_exit)
      File.mkdir_p!(Path.join(dir, "settings"))
      File.mkdir_p!(Path.join(dir, "run"))
      File.write!(Path.join(dir, "settings/settings.env"), settings)

      runner =
        ~s(self="$1"; gluetun_bin="$2/gluetun"; netns_hold_bin="$2/vpn-netns-hold"; ) <>
          ~s(dir="$3"; run="$3/run"; log="$3/gluetun.log"; pasta_log="$3/pasta.log"; ) <>
          ~s(snapshot="$3/run/settings.env"; fifo="$3/run/gluetun.fifo"; ) <>
          ~s(pasta_fifo="$3/run/pasta.fifo"; servers_stamp="$3/run/servers-updated"; ) <>
          ~s(servers_json="$3/run/servers.json"; netns_dir="$3/netns"; ) <>
          ~s(netns_link="$3/netns/vpn"; gluetun_resolv_conf="$3/run/resolv.conf"; proxy_auth_file="$3/run/proxyauth"; ) <>
          ~s(stop_file="$3/stop"; ) <>
          ~s(sleep\(\) { [ ! -f "$stop_file" ] || exit 0; command sleep 0.05; }; ) <>
          ~s(supervise)

      path = bin <> ":" <> System.get_env("PATH")
      task = Task.async(fn -> sh(runner, [bin, dir], [{"PATH", path}]) end)
      on_exit(fn -> File.write(Path.join(dir, "stop"), "") end)
      task
    end

    defp stop_supervise(dir, task) do
      File.write!(Path.join(dir, "stop"), "")
      Task.await(task, 15_000)
    end

    defp calls(dir) do
      case File.read(Path.join(dir, "calls.log")) do
        {:ok, text} -> String.split(text, "\n", trim: true)
        {:error, _} -> []
      end
    end

    # Polls calls.log until `fun` holds for its lines, for up to 10 seconds.
    defp wait_for(dir, fun, tries \\ 200) do
      lines = calls(dir)

      cond do
        fun.(lines) ->
          lines

        tries == 0 ->
          flunk("timed out; calls so far:\n" <> Enum.join(lines, "\n"))

        true ->
          Process.sleep(50)
          wait_for(dir, fun, tries - 1)
      end
    end

    defp count(lines, prefix), do: Enum.count(lines, &String.starts_with?(&1, prefix))
    defp index(lines, prefix), do: Enum.find_index(lines, &String.starts_with?(&1, prefix))
    defp pid_file(dir, name), do: dir |> Path.join(name) |> File.read!() |> String.trim()

    # As the loop's own `alive`: a zombie (state Z in /proc/<pid>/stat) or a
    # missing process is dead. `kill -0` succeeds on a zombie.
    defp alive?(pid) do
      case File.read("/proc/#{pid}/stat") do
        {:ok, stat} -> not String.match?(stat, ~r/\) Z /)
        {:error, _} -> false
      end
    end

    # Polls until `pid` is dead, for up to 5 seconds; true when it died.
    defp dies?(pid, tries \\ 100) do
      cond do
        not alive?(pid) -> true
        tries == 0 -> false
        true -> Process.sleep(50) && dies?(pid, tries - 1)
      end
    end

    # The directory entry itself, not just its target: File.exists?/1 is
    # false for a dangling symlink.
    defp link_gone?(path), do: File.lstat(path) == {:error, :enoent}

    @enabled "VPN_ENABLED=true\n"

    test "the first start brings up the holders and kill switch, then pasta, then gluetun", %{
      tmp_dir: dir
    } do
      task = start_supervise(dir, @enabled)
      lines = wait_for(dir, &(count(&1, "gluetun start") >= 1))
      holder = pid_file(dir, "holder.pid")
      mydia_holder = pid_file(dir, "mydia_holder.pid")
      link = File.read_link(Path.join(dir, "netns/vpn"))
      stop_supervise(dir, task)

      netns = "nsenter --net=/proc/#{holder}/ns/net"

      order =
        Enum.map(
          [
            "vpn-netns-hold 1000 1000",
            "#{netns} nft -f -",
            "nft -f -",
            "pasta start --config-net",
            "#{netns} #{dir}/bin/gluetun",
            "gluetun start"
          ],
          &index(lines, &1)
        )

      assert Enum.all?(order, & &1), Enum.join(lines, "\n")
      assert order == Enum.sort(order)

      assert ("pasta start " <>
                "--config-net --netns /proc/#{holder}/ns/net --no-netns-quit -I mydia0 --no-map-gw " <>
                "--host-lo-to-ns-lo --runas 0 -f -u none -T none -U none " <>
                "-t 127.0.0.1/47800 -t 127.0.0.1/47801 -t 127.0.0.1/3030") in lines

      # vpn-exec's path leads to the mydia holder's namespace.
      assert link == {:ok, "/proc/#{mydia_holder}/ns/net"}
    end

    # Docker's default AppArmor profile denies every mount, so nothing the
    # loop runs may need one.
    test "nothing mounts, and nothing uses ip netns", %{tmp_dir: dir} do
      task = start_supervise(dir, @enabled)
      lines = wait_for(dir, &(count(&1, "gluetun start") >= 1))
      File.write!(Path.join(dir, "settings/settings.env"), "VPN_ENABLED=false\n")
      lines = wait_for(dir, &("pasta stop" in &1)) ++ lines
      stop_supervise(dir, task)

      refute Enum.any?(lines, &(&1 =~ ~r/\b(mount|umount|unshare|sysctl)\b|ip netns/)),
             Enum.join(lines, "\n")

      script = File.read!(@script)
      refute script =~ ~r/^\s*[^#\n]*\b(mount|ip netns|sysctl)\b/m
    end

    test "holders in the loop's own namespace, or not up, start nothing", %{tmp_dir: dir} do
      File.write!(Path.join(dir, "same_ns"), "")
      task = start_supervise(dir, @enabled)
      lines = wait_for(dir, &(count(&1, "vpn-netns-hold") >= 2))
      stop_supervise(dir, task)

      assert count(lines, "nft") == 0
      assert count(lines, "pasta") == 0
      refute Enum.any?(lines, &(&1 =~ "gluetun"))
      assert link_gone?(Path.join(dir, "netns/vpn"))

      dir2 = Path.join(dir, "failing")
      File.mkdir_p!(dir2)
      File.write!(Path.join(dir2, "hold_fails"), "")
      task = start_supervise(dir2, @enabled)
      lines = wait_for(dir2, &(count(&1, "vpn-netns-hold") >= 2))
      stop_supervise(dir2, task)

      assert count(lines, "nft") == 0
      refute Enum.any?(lines, &(&1 =~ "gluetun"))
      assert File.read!(Path.join(dir2, "gluetun.log")) =~ "kill switch"
    end

    test "engine_restart keeps netns: a dead gluetun restarts alone", %{tmp_dir: dir} do
      task = start_supervise(dir, @enabled)
      wait_for(dir, &(count(&1, "gluetun start") >= 1))

      System.cmd("kill", ["-KILL", pid_file(dir, "gluetun.pid")])

      lines = wait_for(dir, &(count(&1, "gluetun start") >= 2))
      stop_supervise(dir, task)

      assert count(lines, "vpn-netns-hold") == 1
      assert count(lines, "nft ") == 1
      assert count(lines, "pasta start --config-net") == 1
      refute "pasta stop" in lines
    end

    test "a dead pasta stops gluetun, then restarts pasta, then gluetun", %{tmp_dir: dir} do
      task = start_supervise(dir, @enabled)
      wait_for(dir, &(count(&1, "gluetun start") >= 1))

      # A killed pasta leaves its ready marker behind; the real link goes.
      File.rm!(Path.join(dir, "pasta.ready"))
      System.cmd("kill", ["-KILL", pid_file(dir, "pasta.pid")])

      lines = wait_for(dir, &(count(&1, "gluetun start") >= 2))
      stop_supervise(dir, task)

      after_kill = Enum.drop(lines, index(lines, "gluetun start") + 1)

      order =
        Enum.map(
          ["gluetun stop", "pasta start --config-net", "gluetun start"],
          &index(after_kill, &1)
        )

      assert Enum.all?(order, & &1), Enum.join(lines, "\n")
      assert order == Enum.sort(order)
      assert count(lines, "vpn-netns-hold") == 1
      assert count(lines, "nft ") == 1
    end

    # Mydia owns its holder and can kill it; vpn-exec then fails closed, and
    # the loop rebuilds everything on a fresh namespace.
    test "a dead holder stops gluetun and pasta and rebuilds the namespace", %{tmp_dir: dir} do
      task = start_supervise(dir, @enabled)
      wait_for(dir, &(count(&1, "gluetun start") >= 1))
      first_holder = pid_file(dir, "holder.pid")

      System.cmd("kill", ["-KILL", pid_file(dir, "mydia_holder.pid")])

      lines = wait_for(dir, &(count(&1, "gluetun start") >= 2))
      second_mydia_holder = pid_file(dir, "mydia_holder.pid")
      link = File.read_link(Path.join(dir, "netns/vpn"))
      stop_supervise(dir, task)

      after_kill = Enum.drop(lines, index(lines, "gluetun start") + 1)

      order =
        Enum.map(
          [
            "gluetun stop",
            "pasta stop",
            "vpn-netns-hold",
            "nft -f -",
            "pasta start",
            "gluetun start"
          ],
          &index(after_kill, &1)
        )

      assert Enum.all?(order, & &1), Enum.join(lines, "\n")
      assert order == Enum.sort(order)
      assert dies?(first_holder)
      assert link == {:ok, "/proc/#{second_mydia_holder}/ns/net"}
      assert File.read!(Path.join(dir, "gluetun.log")) =~ "holder exited"
    end

    test "restart re-runs pasta with new ports", %{tmp_dir: dir} do
      task = start_supervise(dir, @enabled)
      wait_for(dir, &(count(&1, "gluetun start") >= 1))

      File.write!(Path.join(dir, "settings/settings.env"), @enabled <> "CONTROL_PORT=50000\n")

      lines = wait_for(dir, &(count(&1, "gluetun start") >= 2))
      stop_supervise(dir, task)

      restarted = Enum.drop(lines, index(lines, "gluetun stop"))
      pasta_stop = index(restarted, "pasta stop")
      pasta_start = index(restarted, "pasta start --config-net")
      gluetun_start = index(restarted, "gluetun start")

      assert pasta_stop && pasta_start && gluetun_start, Enum.join(lines, "\n")
      assert pasta_stop < pasta_start and pasta_start < gluetun_start
      assert Enum.at(restarted, pasta_start) =~ "-t 127.0.0.1/50000 "
      assert count(lines, "vpn-netns-hold") == 1
    end

    test "turning tunneling off restarts pasta without the API forward", %{tmp_dir: dir} do
      task = start_supervise(dir, @enabled <> "TUNNEL_TORRENTS=1\n")
      lines = wait_for(dir, &(count(&1, "gluetun start") >= 1))
      assert Enum.at(lines, index(lines, "pasta start")) =~ ~r{-t 127\.0\.0\.1/3030$}

      File.write!(Path.join(dir, "settings/settings.env"), @enabled <> "TUNNEL_TORRENTS=0\n")

      lines = wait_for(dir, &(count(&1, "gluetun start") >= 2))
      stop_supervise(dir, task)

      restarted = Enum.drop(lines, index(lines, "gluetun stop"))
      pasta_stop = index(restarted, "pasta stop")
      pasta_start = index(restarted, "pasta start")
      assert pasta_stop && pasta_start && pasta_stop < pasta_start, Enum.join(lines, "\n")
      refute Enum.at(restarted, pasta_start) =~ ~r{(^| )-t 127\.0\.0\.1/3030( |$)}
      assert Enum.at(restarted, pasta_start) =~ ~r{-t 127\.0\.0\.1/47801$}
    end

    test "gluetun starts only once pasta has given the namespace a default route", %{
      tmp_dir: dir
    } do
      File.write!(Path.join(dir, "noroute"), "")
      task = start_supervise(dir, @enabled)

      wait_for(dir, &(count(&1, "ip route show default") >= 3))
      assert count(calls(dir), "gluetun start") == 0

      File.rm!(Path.join(dir, "noroute"))
      lines = wait_for(dir, &(count(&1, "gluetun start") >= 1))
      stop_supervise(dir, task)

      checks = for {"ip route show default", i} <- Enum.with_index(lines), do: i
      assert List.last(checks) < index(lines, "gluetun start")
      # Asked inside the namespace.
      assert Enum.at(lines, List.last(checks) - 1) =~ ~r{^nsenter --net=/proc/\d+/ns/net ip route}
      refute File.read!(Path.join(dir, "gluetun.log")) =~ "no default route"
    end

    test "with no default route after 10s gluetun starts anyway, and says so", %{tmp_dir: dir} do
      File.write!(Path.join(dir, "noroute"), "")
      task = start_supervise(dir, @enabled)
      lines = wait_for(dir, &(count(&1, "gluetun start") >= 1))
      stop_supervise(dir, task)

      # The first check, then one after each of the 20 half-second waits.
      assert count(lines, "ip route show default") == 21
      assert File.read!(Path.join(dir, "gluetun.log")) =~ "no default route within 10s"
    end

    test "disabling the VPN stops gluetun, then pasta, then the holders", %{tmp_dir: dir} do
      task = start_supervise(dir, @enabled)
      wait_for(dir, &(count(&1, "gluetun start") >= 1))
      holder = pid_file(dir, "holder.pid")
      mydia_holder = pid_file(dir, "mydia_holder.pid")

      File.write!(Path.join(dir, "settings/settings.env"), "VPN_ENABLED=false\n")

      lines = wait_for(dir, &("pasta stop" in &1))
      # netns_down follows pasta's stop in the same pass.
      holders_died = {dies?(holder), dies?(mydia_holder)}
      unpublished = link_gone?(Path.join(dir, "netns/vpn"))
      stop_supervise(dir, task)

      order = Enum.map(["gluetun stop", "pasta stop"], &index(lines, &1))
      assert Enum.all?(order, & &1), Enum.join(lines, "\n")
      assert order == Enum.sort(order)
      assert unpublished
      assert holders_died == {true, true}
    end

    # pasta outlives gluetun's restarts, and gluetun's log rotates before
    # each of them, so pasta writes a log of its own.
    test "pasta's output goes to pasta.log, gluetun's to gluetun.log", %{tmp_dir: dir} do
      task = start_supervise(dir, @enabled)
      wait_for(dir, &(count(&1, "gluetun start") >= 1))

      wait_for(dir, fn _ ->
        File.read(Path.join(dir, "gluetun.log")) |> elem(1) |> to_string() =~ "gluetun diagnostic"
      end)

      stop_supervise(dir, task)

      assert File.read!(Path.join(dir, "pasta.log")) =~ "pasta diagnostic line"
      refute File.read!(Path.join(dir, "gluetun.log")) =~ "pasta diagnostic line"
    end

    test "conflicting ports start nothing, say why once, and start once fixed", %{tmp_dir: dir} do
      task = start_supervise(dir, @enabled <> "CONTROL_PORT=47801\n")
      wait_for(dir, fn _ -> File.exists?(Path.join(dir, "loop-status")) end)
      Process.sleep(300)
      assert calls(dir) |> count("pasta") == 0
      refute Enum.any?(calls(dir), &(&1 =~ "gluetun"))

      log = File.read!(Path.join(dir, "gluetun.log"))
      assert log =~ "Not starting the VPN: the control port and the proxy port are both 47801"
      assert length(String.split(log, "Not starting the VPN")) == 2

      File.write!(Path.join(dir, "settings/settings.env"), @enabled)
      lines = wait_for(dir, &(count(&1, "gluetun start") >= 1))
      stop_supervise(dir, task)
      assert index(lines, "pasta start") < index(lines, "gluetun start")
    end

    # Mydia's copy cannot be read back while proxyauth is a directory.
    test "gluetun waits until both copies of the proxy credentials match", %{tmp_dir: dir} do
      File.mkdir_p!(Path.join(dir, "proxyauth"))
      task = start_supervise(dir, @enabled)
      wait_for(dir, &(count(&1, "pasta start") >= 1))
      Process.sleep(300)
      refute Enum.any?(calls(dir), &(&1 =~ "gluetun"))

      assert File.read!(Path.join(dir, "gluetun.log")) =~
               "Could not write the VPN proxy's credentials"

      File.rm_rf!(Path.join(dir, "proxyauth"))
      wait_for(dir, &(count(&1, "gluetun start") >= 1))
      stop_supervise(dir, task)

      assert File.read!(Path.join(dir, "proxyauth")) ==
               File.read!(Path.join(dir, "run/proxyauth"))

      assert File.read!(Path.join(dir, "proxyauth")) =~ ~r/^mydia:\S+\n$/
    end

    test "a kill switch that does not load starts nothing and retries", %{tmp_dir: dir} do
      task = start_supervise(dir, @enabled, 1)
      lines = wait_for(dir, &(count(&1, "nft ") >= 2))
      stop_supervise(dir, task)

      assert count(lines, "pasta") == 0
      refute Enum.any?(lines, &(&1 =~ "gluetun"))
      # Each attempt made its own namespace, and none was published.
      assert count(lines, "vpn-netns-hold") >= 2
      assert link_gone?(Path.join(dir, "netns/vpn"))
      assert File.read!(Path.join(dir, "gluetun.log")) =~ "kill switch"
    end
  end

  describe "preflight file" do
    @describetag :tmp_dir

    # Runs the preflight with CapEff (and NoNewPrivs) from a fake status
    # file, `unshare` stubbed to exit with `unshare_exit` (logging its
    # arguments), `ip` to fail, `getcap` printing `:getcap` for vpn-exec and
    # `id -u mydia` printing `:uid`; returns the preflight file.
    defp preflight(dir, capeff, unshare_exit, opts \\ []) do
      bin = Path.join(dir, "bin")
      File.mkdir_p!(bin)
      getcap = Keyword.get(opts, :getcap, "/usr/local/bin/vpn-exec cap_sys_admin=ep")

      stubs = %{
        "unshare" => """
        #!/bin/sh
        echo "$*" >> "#{dir}/unshare.log"
        exit #{unshare_exit}
        """,
        # The probe must not be `ip netns add`, a mount AppArmor denies.
        "ip" => "#!/bin/sh\nexit 1\n",
        "getcap" => """
        #!/bin/sh
        [ "$1" = /usr/local/bin/vpn-exec ] && printf '%s\\n' '#{getcap}'
        """,
        "id" => """
        #!/bin/sh
        [ "$*" = "-u mydia" ] && echo #{Keyword.get(opts, :uid, "1000")}
        """
      }

      for {name, body} <- stubs do
        File.write!(Path.join(bin, name), body)
        File.chmod!(Path.join(bin, name), 0o755)
      end

      status = Path.join(dir, "status")
      no_new_privs = Keyword.get(opts, :no_new_privs, 0)
      File.write!(status, "Name:\tsh\nCapEff:\t#{capeff}\nNoNewPrivs:\t#{no_new_privs}\n")

      {_, 0} =
        sh(~s(dir="$2"; preflight "$3"), [dir, status], [
          {"PATH", bin <> ":" <> System.get_env("PATH")}
        ])

      File.read!(Path.join(dir, "preflight"))
    end

    test "a namespace that cannot be created means sys_admin=missing", %{tmp_dir: dir} do
      # Every capability, but `unshare -n` fails.
      out = preflight(dir, "000001ffffffffff", 1)

      assert out =~ "net_admin=ok\n"
      assert out =~ "sys_admin=missing\n"
      assert out =~ ~r/^pasta=(ok|missing)$/m
      assert out =~ ~r/^tun=(ok|missing)$/m
      assert out =~ ~r/^src_valid_mark=(ok|missing)$/m
      refute out =~ "split_group"
    end

    test "SYS_ADMIN and a working probe mean sys_admin=ok", %{tmp_dir: dir} do
      assert preflight(dir, "000001ffffffffff", 0) =~ "sys_admin=ok\n"
      # A network namespace alone, created by a syscall with no mount.
      assert File.read!(Path.join(dir, "unshare.log")) == "-n true\n"
      # NET_ADMIN only: bit 12.
      out = preflight(dir, "0000000000001000", 0)
      assert out =~ "net_admin=ok\n"
      assert out =~ "sys_admin=missing\n"
    end

    test "vpn_exec and mydia_uid are ok in a normal container", %{tmp_dir: dir} do
      out = preflight(dir, "000001ffffffffff", 0)
      assert out =~ "vpn_exec=ok\n"
      assert out =~ "mydia_uid=ok\n"
    end

    # The kernel ignores vpn-exec's file capability under no_new_privs.
    test "no_new_privs means vpn_exec=missing", %{tmp_dir: dir} do
      assert preflight(dir, "000001ffffffffff", 0, no_new_privs: 1) =~ "vpn_exec=missing\n"
    end

    # A PGID remap re-applies the capability, which fails without SETFCAP.
    test "vpn-exec without cap_sys_admin means vpn_exec=missing", %{tmp_dir: dir} do
      assert preflight(dir, "000001ffffffffff", 0, getcap: "") =~ "vpn_exec=missing\n"

      assert preflight(dir, "000001ffffffffff", 0,
               getcap: "/usr/local/bin/vpn-exec cap_net_raw=ep"
             ) =~ "vpn_exec=missing\n"
    end

    test "mydia running as root (PUID=0) means mydia_uid=missing", %{tmp_dir: dir} do
      assert preflight(dir, "000001ffffffffff", 0, uid: "0") =~ "mydia_uid=missing\n"
    end
  end

  describe "the HTTP proxy" do
    test "is on, on loopback, in stealth mode, whatever the user sets" do
      lines =
        gluetun_env([
          {"MYDIA_VPN_SERVICE_PROVIDER", "mullvad"},
          {"MYDIA_VPN_HTTPPROXY", "off"},
          {"MYDIA_VPN_HTTPPROXY_LISTENING_ADDRESS", ":8888"},
          {"MYDIA_VPN_HTTPPROXY_STEALTH", "off"}
        ])

      assert last_value(lines, "HTTPPROXY") == "on"
      assert last_value(lines, "HTTPPROXY_LISTENING_ADDRESS") == "127.0.0.1:47801"
      assert last_value(lines, "HTTPPROXY_STEALTH") == "on"
    end
  end

  @tag :tmp_dir
  test "TUNNEL_TORRENTS is accepted, not dropped", %{tmp_dir: dir} do
    path = settings_file(dir, "VPN_ENABLED=true\nTUNNEL_TORRENTS=0\n")

    {out, 0} =
      sh(~s(read_settings_file "$2" && printf '%s|%s' "$settings_enabled" "$dropped"), [path])

    assert out == "true|"
  end

  # Run as a regular user the script stops at the preflight (no NET_ADMIN, no
  # SYS_ADMIN); VPN_AS_MYDIA=false keeps it from touching anything as mydia.
  test "the built-in client turned off in env no longer keeps the VPN down" do
    assert {out, 0} =
             System.cmd("sh", [@script],
               env: isolated_env([{"MYDIA_TORRENT_ENABLED", " Off "}, {"VPN_AS_MYDIA", "false"}]),
               stderr_to_stdout: true
             )

    refute out =~ "MYDIA_TORRENT_ENABLED"
    assert out =~ "VPN: preflight failed"
  end
end
