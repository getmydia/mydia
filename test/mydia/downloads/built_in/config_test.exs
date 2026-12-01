defmodule Mydia.Downloads.BuiltIn.ConfigTest do
  use ExUnit.Case, async: true

  alias Mydia.Config.Schema.BuiltInTorrent
  alias Mydia.Config.Schema.Vpn
  alias Mydia.Downloads.BuiltIn.Config
  alias Mydia.Vpn.Config, as: VpnConfig

  # `fields` are the section's values (what the layered config resolved); a
  # `vpn_`-prefixed field belongs to the `vpn` section, under its bare name,
  # and reaches the client as the VPN's `Mydia.Vpn.Config`. `:env` in opts is
  # the raw environment, read only for warnings and the interface override.
  #
  # rqbit is "installed" and nothing is recorded in the state directory unless
  # a test says otherwise, so the auto-enable rule does not depend on the
  # machine running the tests.
  defp load(fields, types, opts \\ []) do
    {env, opts} = Keyword.pop(opts, :env, %{})

    opts =
      opts
      |> Keyword.put_new(:find_executable, fn "rqbit" -> "/bin/rqbit" end)
      |> Keyword.put_new(:file_exists?, fn _path -> false end)

    {vpn, torrent} =
      Enum.split_with(fields, fn {key, _} -> String.starts_with?(Atom.to_string(key), "vpn_") end)

    vpn =
      for {key, value} <- vpn,
          do:
            {key |> Atom.to_string() |> String.replace_prefix("vpn_", "") |> String.to_atom(),
             value}

    section = struct!(BuiltInTorrent, torrent)
    vpn = VpnConfig.from_runtime(struct!(Vpn, vpn), section.through_vpn, env)

    Config.from_runtime(section, env, types, Keyword.put(opts, :vpn, vpn))
  end

  defp no_rqbit, do: [find_executable: fn "rqbit" -> nil end]

  defp remembered, do: [file_exists?: &(&1 == "/config/rqbit/enabled")]

  describe "from_runtime/4 auto-enable" do
    test "is on for a new install, one with no other download client" do
      assert %Config{enabled?: true, explicit: nil} = load([], [])
    end

    test "is off for an existing install with a client of any kind" do
      for type <-
            [:qbittorrent, :transmission, :rqbit, :rtorrent, :debrid, :blackhole] ++
              [:sabnzbd, :nzbget] do
        assert %Config{enabled?: false} = load([], [type]), inspect(type)
      end
    end

    test "stays on once recorded, whatever clients are added later" do
      assert %Config{enabled?: true} = load([], [:qbittorrent, :sabnzbd], remembered())
      assert %Config{enabled?: true} = load([], :unknown, remembered())
      assert %Config{enabled?: true} = load([], [:qbittorrent], remembered() ++ no_rqbit())
    end

    test "the record is looked for under the section's state_path" do
      opts = [file_exists?: &(&1 == "/state/enabled")]
      assert %Config{enabled?: true} = load([state_path: "/state"], [:x], opts)
      assert %Config{enabled?: false} = load([], [:x], opts)
      assert Config.marker_path(%Config{state_dir: "/state"}) == "/state/enabled"
    end

    test "enabled: false turns a recorded install off" do
      assert %Config{enabled?: false, explicit: false} =
               load([enabled: false], [], remembered())
    end

    test "is off when rqbit is not installed" do
      assert %Config{enabled?: false, rqbit_missing?: true} = load([], [], no_rqbit())
    end

    test "names a missing rqbit only when it is what keeps a new install off" do
      assert %Config{rqbit_missing?: false} = load([], [])
      assert %Config{rqbit_missing?: false} = load([], [:qbittorrent], no_rqbit())
      assert %Config{rqbit_missing?: false} = load([], :unknown, no_rqbit())
      assert %Config{rqbit_missing?: false} = load([enabled: false], [], no_rqbit())
      assert %Config{rqbit_missing?: false} = load([], [], remembered() ++ no_rqbit())
    end

    test "an explicit true turns it on even without rqbit on the PATH" do
      assert %Config{enabled?: true, explicit: true} = load([enabled: true], [], no_rqbit())
    end

    test "stays off when the configured clients could not be read" do
      assert %Config{enabled?: false} = load([], :unknown)
      assert %Config{enabled?: true} = load([enabled: true], :unknown)
    end

    test "enabled forces either way" do
      assert %Config{enabled?: true} = load([enabled: true], [:qbittorrent])
      assert %Config{enabled?: false} = load([enabled: false], [])
    end

    test "an unrecognised MYDIA_TORRENT_ENABLED warns" do
      config = load([], [], env: %{"MYDIA_TORRENT_ENABLED" => "maybe"})
      assert config.enabled?
      assert {:invalid_enabled, "maybe"} in config.warnings

      assert %Config{enabled?: false} =
               load([], [:rtorrent], env: %{"MYDIA_TORRENT_ENABLED" => "maybe"})
    end

    test "recognised or blank MYDIA_TORRENT_ENABLED spellings do not warn" do
      for value <- ~w(true TRUE 1 yes On false off 0) ++ ["", " "] do
        assert %Config{warnings: []} = load([], [], env: %{"MYDIA_TORRENT_ENABLED" => value}),
               value
      end
    end
  end

  # A tunneled rqbit runs capless in the VPN namespace, where ports below
  # 1024 need a capability it does not have and a sysctl nothing can set.
  describe "from_runtime/4 tunneled low ports" do
    test "a tunneled client with a port below 1024 stays off, with a warning" do
      config = load([enabled: true, vpn_enabled: true, listen_port: 443], [])
      refute config.enabled?
      assert {:tunneled_low_port, 443, 3030} in config.warnings

      config = load([enabled: true, vpn_enabled: true, api_port: 80], [])
      refute config.enabled?
      assert {:tunneled_low_port, 51413, 80} in config.warnings
    end

    test "a direct client keeps its low ports" do
      config = load([enabled: true, vpn_enabled: true, through_vpn: false, listen_port: 443], [])
      assert config.enabled?
      assert config.port == 443
      refute Enum.any?(config.warnings, &match?({:tunneled_low_port, _, _}, &1))

      assert load([enabled: true, api_port: 80], []).enabled?
    end

    test "1024 and above, or a client that is off anyway, raise nothing" do
      assert load([enabled: true, vpn_enabled: true, listen_port: 1024, api_port: 1024], []).enabled?

      assert %Config{warnings: []} =
               load([enabled: false, vpn_enabled: true, listen_port: 443], [])
    end
  end

  # Clients are looked up by name, so the built-in client never runs beside
  # another client that has its name.
  describe "from_runtime/4 reserved name" do
    test "a recorded install is kept off, with a warning, when the name is taken" do
      config = load([], [:sabnzbd], [{:name_taken, true} | remembered()])
      refute config.enabled?
      assert {:reserved_name_taken} in config.warnings
    end

    test "an explicit true is kept off too" do
      config = load([enabled: true], [:sabnzbd], name_taken: true)
      refute config.enabled?
      assert {:reserved_name_taken} in config.warnings
    end

    test "no warning when it was off anyway" do
      assert %Config{enabled?: false, warnings: []} = load([], [:qbittorrent], name_taken: true)
      assert %Config{warnings: []} = load([], [], [{:name_taken, true} | no_rqbit()])
      assert %Config{warnings: []} = load([], :unknown, name_taken: true)
      assert %Config{warnings: []} = load([enabled: false], [], name_taken: true)
    end

    test "a free name changes nothing" do
      assert %Config{enabled?: true, warnings: []} = load([], [], name_taken: false)
    end
  end

  describe "from_runtime/4 values" do
    test "defaults" do
      config = load([], [])
      assert config.download_path == "/data/downloads"
      assert config.state_dir == "/config/rqbit"
      assert config.port == 51413
      assert config.api_port == 3030
      assert config.tunnel? == false
      assert config.vpn_interface == nil
      assert config.warnings == []
    end

    test "reads paths and ports from the section, and tunnels with the VPN on" do
      section = [
        download_path: "/downloads",
        state_path: "/state/rqbit",
        listen_port: 6881,
        api_port: 4036,
        vpn_enabled: true,
        vpn_provider: "protonvpn",
        vpn_type: "openvpn"
      ]

      config = load(section, [])

      assert config.download_path == "/downloads"
      assert config.state_dir == "/state/rqbit"
      assert config.port == 6881
      assert config.api_port == 4036
      assert config.tunnel?
      assert config.vpn_interface == "tun0"
    end

    test "min_free_space_bytes is decimal gigabytes, 5 GB by default" do
      assert load([], []).min_free_space_bytes == 5_000_000_000
      assert load([min_free_space_gb: 12], []).min_free_space_bytes == 12_000_000_000
      assert load([min_free_space_gb: 0], []).min_free_space_bytes == 0
    end

    test "tunnel? follows the VPN being on and through_vpn, not the provider" do
      refute load([vpn_provider: "pia"], []).tunnel?
      assert load([vpn_enabled: true], []).tunnel?
      refute load([vpn_enabled: true, through_vpn: false], []).tunnel?
      assert load([vpn_enabled: true, through_vpn: false], []).vpn_interface == nil
    end

    test "a tunneled client binds to the VPN's interface" do
      assert load([vpn_enabled: true, vpn_type: "wireguard"], []).vpn_interface == "wg0"
      env = %{"MYDIA_VPN_VPN_INTERFACE" => "tun5"}
      assert load([vpn_enabled: true], [], env: env).vpn_interface == "tun5"
    end

    test "a bad port in the environment warns" do
      config =
        load([], [], env: %{"MYDIA_TORRENT_PORT" => "nope", "MYDIA_TORRENT_API_PORT" => "70000"})

      assert {:invalid_port, "nope"} in config.warnings
      assert {:invalid_api_port, "70000"} in config.warnings
      assert %Config{warnings: []} = load([], [], env: %{"MYDIA_TORRENT_PORT" => "6881"})
      assert %Config{warnings: []} = load([], [], env: %{"MYDIA_TORRENT_PORT" => " "})
      assert %Config{warnings: []} = load([], [], env: %{"MYDIA_TORRENT_PORT" => " 51413 "})
    end

    test "a bad priority in the environment warns" do
      for bad <- ["first", "0", "-1", "2.5"] do
        config = load([], [], env: %{"MYDIA_TORRENT_PRIORITY" => bad})
        assert {:invalid_priority, bad} in config.warnings
      end

      for good <- ["1", " 7 ", " "] do
        assert %Config{warnings: []} = load([], [], env: %{"MYDIA_TORRENT_PRIORITY" => good})
      end
    end

    test "a bad disk reserve in the environment warns" do
      for bad <- ["lots", "-1", "2.5"] do
        config = load([], [], env: %{"MYDIA_TORRENT_MIN_FREE_SPACE_GB" => bad})
        assert {:invalid_min_free_space, bad} in config.warnings
      end

      for good <- ["0", "12", " 7 ", " "] do
        config = load([], [], env: %{"MYDIA_TORRENT_MIN_FREE_SPACE_GB" => good})
        assert config.warnings == [], inspect(good)
      end
    end

    test "rate limits convert from KiB/s to bytes per second, nil meaning unlimited" do
      config = load([download_limit_kib: 2048, upload_limit_kib: 16], [])
      assert config.download_limit_bps == 2_097_152
      assert config.upload_limit_bps == 16_384

      unlimited = load([], [])
      assert unlimited.download_limit_bps == nil
      assert unlimited.upload_limit_bps == nil
    end

    test "a bad rate limit in the environment warns" do
      config =
        load([], [],
          env: %{
            "MYDIA_TORRENT_DOWNLOAD_LIMIT" => "fast",
            "MYDIA_TORRENT_UPLOAD_LIMIT" => "15"
          }
        )

      assert {:invalid_download_limit, "fast"} in config.warnings
      assert {:invalid_upload_limit, "15"} in config.warnings

      assert %Config{warnings: []} =
               load([], [], env: %{"MYDIA_TORRENT_DOWNLOAD_LIMIT" => " 100 "})
    end
  end

  describe "restart_key/1" do
    test "seeding fields do not change it, with the VPN off or on" do
      new = [seed_ratio: 2.0, seed_time: 60, seed_goal_action: "remove"]

      for vpn <- [[], [vpn_enabled: true, vpn_provider: "pia"]] do
        base = load(vpn, [])
        changed = load(vpn ++ new, [])
        assert Config.restart_key(base) == Config.restart_key(changed)
        assert changed.seed_goal_action == :remove
        assert changed.seed_ratio == 2.0
        assert changed.seed_time == 60
      end

      assert load([], []).seed_goal_action == :pause
    end

    # Speed limits reach rqbit as command-line flags, so a change must restart it.
    test "speed limits change it, with the VPN off or on" do
      for vpn <- [[], [vpn_enabled: true, vpn_provider: "pia"]],
          limit <- [[download_limit_kib: 100], [upload_limit_kib: 50]] do
        refute Config.restart_key(load(vpn, [])) == Config.restart_key(load(vpn ++ limit, []))
      end
    end

    test "ignores warnings and nothing else" do
      a = load([], [], env: %{"MYDIA_TORRENT_PORT" => "nope"})
      b = load([], [])
      refute a.warnings == b.warnings
      assert Config.restart_key(a) == Config.restart_key(b)
      refute Map.has_key?(Config.restart_key(a), :warnings)

      refute Config.restart_key(load([listen_port: 1], [])) == Config.restart_key(b)
      refute Config.restart_key(load([upload_limit_kib: 100], [])) == Config.restart_key(b)

      # The VPN's own settings are `Mydia.Vpn.Manager`'s to apply.
      vpn_on = load([vpn_enabled: true, vpn_provider: "mullvad"], [])

      assert Config.restart_key(load([vpn_enabled: true, vpn_provider: "pia"], [])) ==
               Config.restart_key(vpn_on)
    end

    test "priority defaults to 10 and never restarts the engine" do
      assert load([], []).priority == 10
      assert load([priority: 2], []).priority == 2
      assert Config.restart_key(load([priority: 2], [])) == Config.restart_key(load([], []))
    end

    test "the free space reserve never restarts the engine, VPN on or off" do
      for vpn <- [[], [vpn_enabled: true, vpn_provider: "pia"]] do
        a = load(vpn, [])
        b = load([min_free_space_gb: 20] ++ vpn, [])
        refute a.min_free_space_bytes == b.min_free_space_bytes
        assert Config.restart_key(a) == Config.restart_key(b)
      end
    end

    test "with the VPN off, VPN fields do not count" do
      off = load([], [])

      for fields <- [
            [vpn_provider: "pia"],
            [vpn_type: "wireguard"],
            [vpn_openvpn_user: "u", vpn_openvpn_password: "p"],
            [vpn_server_countries: "Atlantis", vpn_port_forwarding: true]
          ] do
        assert Config.restart_key(load(fields, [])) == Config.restart_key(off), inspect(fields)
      end

      assert Config.restart_key(load([], [], env: %{"MYDIA_VPN_FOO" => "x"})) ==
               Config.restart_key(off)

      refute Config.restart_key(load([vpn_enabled: true], [])) == Config.restart_key(off)

      # Torrents kept off the tunnel run as they do with the VPN off.
      assert Config.restart_key(load([vpn_enabled: true, through_vpn: false], [])) ==
               Config.restart_key(load([through_vpn: false], []))

      refute Config.restart_key(load([download_path: "/elsewhere"], [])) ==
               Config.restart_key(off)
    end
  end

  describe "child_env_unset/1" do
    test "unsets the VPN variables and Mydia's secrets, nothing else" do
      env = %{
        "MYDIA_VPN_WIREGUARD_PRIVATE_KEY" => "k",
        "MYDIA_VPN_SERVER_REGIONS" => "Netherlands",
        "SECRET_KEY_BASE" => "s",
        "DATABASE_URL" => "postgres://u:p@db/mydia",
        "GUARDIAN_SECRET_KEY" => "g",
        "SOME_API_TOKEN" => "t",
        "SMTP_PASSWORD" => "p",
        "TMDB_KEY" => "k",
        "PATH" => "/bin",
        "HOME" => "/home/mydia",
        "MYDIA_TORRENT_PORT" => "51413"
      }

      unset = Config.child_env_unset(env)
      assert Enum.all?(unset, &match?({_, false}, &1))

      assert unset |> Enum.map(&elem(&1, 0)) |> Enum.sort() ==
               Enum.sort(~w(
                 MYDIA_VPN_WIREGUARD_PRIVATE_KEY MYDIA_VPN_SERVER_REGIONS SECRET_KEY_BASE
                 DATABASE_URL GUARDIAN_SECRET_KEY SOME_API_TOKEN SMTP_PASSWORD TMDB_KEY
               ))
    end
  end
end
