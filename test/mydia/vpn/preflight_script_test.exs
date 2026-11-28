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

  defp gluetun_env(vars, settings \\ "/nonexistent/settings.env") do
    {out, 0} =
      sh(
        ~s(run_with_gluetun_env "$2" 65530 "$3"),
        [System.find_executable("env"), settings],
        vars
      )

    String.split(out, "\n")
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
          {"MYDIA_VPN_SPLIT_TUNNEL_GID", "1"},
          {"MYDIA_VPN_HTTP_CONTROL_SERVER_AUTH_CONFIG_FILEPATH", "/tmp/evil.toml"},
          {"MYDIA_VPN_HTTP_CONTROL_SERVER_AUTH_DEFAULT_ROLE", ~s({"auth":"none"})}
        ])

      assert last_value(lines, "DNS_SERVER") == "on"
      assert last_value(lines, "SPLIT_TUNNEL_GID") == "65530"
      assert last_value(lines, "HTTP_CONTROL_SERVER_AUTH_CONFIG_FILEPATH") == @auth_toml
      assert last_value(lines, "HTTP_CONTROL_SERVER_AUTH_DEFAULT_ROLE") == "{}"
    end

    # gluetun dereferences nil without these; upstream's image sets them as ENV.
    test "refreshes the server list daily unless the operator overrides it" do
      assert last_value(gluetun_env([]), "UPDATER_PERIOD") == "24h"

      assert last_value(gluetun_env([{"MYDIA_VPN_UPDATER_PERIOD", "0"}]), "UPDATER_PERIOD") ==
               "0"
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
        ~s(gluetun_bin="$2"; dir="$3"; run="$3"; log="$3/gluetun.log"; ) <>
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
        ~s(gluetun_bin="$2"; dir="$3"; run="$3"; log="$3/gluetun.log"; ) <>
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

  describe "split_gid" do
    @describetag :tmp_dir

    defp split_gid(settings, vars \\ []) do
      {out, 0} =
        sh(~s(torrent_gid=65530; vpn_gid=65531; split_gid "$2"), [settings], vars)

      out
    end

    test "TUNNEL_TORRENTS=0 selects mydia-vpn, 1 or absent mydia-torrent", %{tmp_dir: dir} do
      assert split_gid(settings_file(dir, "VPN_ENABLED=true\nTUNNEL_TORRENTS=0\n")) == "65531"
      assert split_gid(settings_file(dir, "VPN_ENABLED=true\nTUNNEL_TORRENTS=1\n")) == "65530"
      assert split_gid(settings_file(dir, "VPN_ENABLED=true\n")) == "65530"
      assert split_gid(Path.join(dir, "absent")) == "65530"
      # The last line wins, as in gluetun's env.
      assert split_gid(settings_file(dir, "TUNNEL_TORRENTS=0\nTUNNEL_TORRENTS=1\n")) == "65530"
    end

    test "MYDIA_TORRENT_THROUGH_VPN in the env wins over the file", %{tmp_dir: dir} do
      tunneled = settings_file(dir, "VPN_ENABLED=true\nTUNNEL_TORRENTS=1\n")

      for word <- ["false", "0", "no", "OFF", " Off "] do
        assert split_gid(tunneled, [{"MYDIA_TORRENT_THROUGH_VPN", word}]) == "65531", word
      end

      direct = settings_file(dir, "VPN_ENABLED=true\nTUNNEL_TORRENTS=0\n")

      for word <- ["true", "1", "yes", "On", " TRUE "] do
        assert split_gid(direct, [{"MYDIA_TORRENT_THROUGH_VPN", word}]) == "65530", word
      end
    end

    test "a blank or unparseable env value leaves the file in charge", %{tmp_dir: dir} do
      direct = settings_file(dir, "VPN_ENABLED=true\nTUNNEL_TORRENTS=0\n")
      assert split_gid(direct, [{"MYDIA_TORRENT_THROUGH_VPN", "  "}]) == "65531"
      assert split_gid(direct, [{"MYDIA_TORRENT_THROUGH_VPN", "maybe"}]) == "65531"
    end
  end

  describe "drop_stale_split_mark" do
    @describetag :tmp_dir

    @iptables_bins ~w(iptables iptables-nft iptables-legacy ip6tables ip6tables-nft ip6tables-legacy)

    # Stand-ins for every iptables variant: each logs its arguments and
    # succeeds `copies` times (one stale rule removed per call), then fails as
    # iptables does for a missing rule. They shadow any real binary on PATH.
    defp drop_stale(dir, gid, copies) do
      log = Path.join(dir, "iptables.log")

      for bin <- @iptables_bins do
        path = Path.join(dir, bin)
        count = Path.join(dir, bin <> ".count")

        File.write!(path, """
        #!/bin/sh
        echo "#{bin} $*" >> "#{log}"
        n=$(cat "#{count}" 2>/dev/null || echo 0)
        [ "$n" -lt #{copies} ] || exit 1
        echo $((n + 1)) > "#{count}"
        """)

        File.chmod!(path, 0o755)
      end

      {_, 0} =
        sh(~s(torrent_gid=65530; vpn_gid=65531; drop_stale_split_mark "$2"), [gid], [
          {"PATH", dir <> ":" <> System.get_env("PATH")}
        ])

      log |> File.read!() |> String.split("\n", trim: true)
    end

    test "torrents going direct removes mydia-torrent's marking rule", %{tmp_dir: dir} do
      calls = drop_stale(dir, "65531", 2)

      for bin <- @iptables_bins do
        rule = "#{bin} -t mangle -D OUTPUT -m owner --gid-owner 65530 -j MARK --set-mark 0x5154"
        # Two stale copies removed, then the third delete finds none.
        assert Enum.count(calls, &(&1 == rule)) == 3, bin
      end

      refute Enum.any?(calls, &String.contains?(&1, "65531"))
    end

    test "torrents through the VPN, or an unchanged group, keep the current rule", %{
      tmp_dir: dir
    } do
      calls = drop_stale(dir, "65530", 0)

      assert length(calls) == length(@iptables_bins)
      assert Enum.all?(calls, &String.contains?(&1, "--gid-owner 65531 "))
      refute Enum.any?(calls, &String.contains?(&1, "65530"))
    end
  end

  describe "bad_split_groups" do
    defp bad_groups(torrent, vpn, mydia) do
      {out, 0} = sh(~s(bad_split_groups "$2" "$3" "$4"), [torrent, vpn, mydia])
      out
    end

    test "both groups must exist, differ from each other and from mydia's gid" do
      assert bad_groups("65530", "65531", "1000") == ""
      assert bad_groups("", "65531", "1000") == "mydia-torrent"
      assert bad_groups("65530", "", "1000") == "mydia-vpn"
      assert bad_groups("1000", "65531", "1000") == "mydia-torrent"
      assert bad_groups("65530", "1000", "1000") == "mydia-vpn"
      assert bad_groups("65530", "65530", "1000") == "mydia-vpn"
      assert bad_groups("", "", "1000") == "mydia-torrent mydia-vpn"
    end
  end

  describe "start_gluetun" do
    @describetag :tmp_dir

    # Starts gluetun as the loop does, with a stand-in that prints its env
    # into the log, and returns the log's lines. Opening the FIFO read-write
    # (which never blocks) and closing it releases the log writer even if
    # gluetun died before opening it, so a failure cannot hang the test.
    defp started_env(dir, settings, vars) do
      bin = Path.join(dir, "gluetun")
      File.write!(bin, "#!/bin/sh\nenv\n")
      File.chmod!(bin, 0o755)
      File.mkdir_p!(Path.join(dir, "work"))

      runner =
        ~s(self="$1"; gluetun_bin="$2"; dir="$3"; run="$3/work"; log="$3/gluetun.log"; ) <>
          ~s(snapshot="$4"; fifo="$3/work/gluetun.fifo"; ) <>
          ~s(servers_stamp="$3/work/servers-updated"; servers_json="$3/work/servers.json"; ) <>
          ~s(hash=h; dropped=; invalid=0; torrent_gid=65530; vpn_gid=65531; ) <>
          ~s(start_gluetun; wait "$pid"; ) <>
          ~s(exec 3<>"$fifo"; exec 3>&-; wait "$writer")

      {_, 0} = sh(runner, [bin, dir, settings], vars)
      dir |> Path.join("gluetun.log") |> File.read!() |> String.split("\n")
    end

    test "starts with the built-in client off, in the group the settings select", %{
      tmp_dir: dir
    } do
      direct =
        settings_file(dir, "VPN_ENABLED=true\nVPN_SERVICE_PROVIDER=custom\nTUNNEL_TORRENTS=0\n")

      lines = started_env(dir, direct, [{"MYDIA_TORRENT_ENABLED", "false"}])

      assert last_value(lines, "SPLIT_TUNNEL_GID") == "65531"
      assert last_value(lines, "VPN_SERVICE_PROVIDER") == "custom"
      refute Enum.any?(lines, &String.starts_with?(&1, "TUNNEL_TORRENTS="))
    end

    test "tunnels torrents by default and lets the env override the file", %{tmp_dir: dir} do
      tunneled = settings_file(dir, "VPN_ENABLED=true\nTUNNEL_TORRENTS=1\n")
      assert last_value(started_env(dir, tunneled, []), "SPLIT_TUNNEL_GID") == "65530"

      lines = started_env(dir, tunneled, [{"MYDIA_TORRENT_THROUGH_VPN", "false"}])
      assert last_value(lines, "SPLIT_TUNNEL_GID") == "65531"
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
      assert last_value(lines, "HTTPPROXY_LISTENING_ADDRESS") == "127.0.0.1:8888"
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
  # groups); VPN_AS_MYDIA=false keeps it from touching anything as mydia.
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
