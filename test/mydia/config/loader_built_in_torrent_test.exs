defmodule Mydia.Config.LoaderBuiltInTorrentTest do
  # async: false because Loader.reload/1 mutates the global :runtime_config env.
  use ExUnit.Case, async: false

  alias Mydia.Config.Env.BuiltInTorrentEnv
  alias Mydia.Config.Loader
  alias Mydia.Config.Loader.YamlMigrations

  defp env(map), do: fn name -> Map.get(map, name) end

  test "port parses" do
    assert BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_PORT" => "6881"})).listen_port == 6881
  end

  test "bad port is left out" do
    refute Map.has_key?(
             BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_PORT" => "abc"})),
             :listen_port
           )
  end

  test "out-of-range ports are left out so validation cannot fail at boot" do
    for bad <- ["0", "70000", "-1", "65536"],
        {var, key} <- [
          {"MYDIA_TORRENT_PORT", :listen_port},
          {"MYDIA_TORRENT_API_PORT", :api_port}
        ] do
      refute Map.has_key?(BuiltInTorrentEnv.load(env(%{var => bad})), key)
    end

    assert BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_API_PORT" => "65535"})).api_port == 65535

    section = BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_PORT" => "70000"}))

    assert Mydia.Config.Schema.BuiltInTorrent.changeset(
             %Mydia.Config.Schema.BuiltInTorrent{},
             section
           ).valid?
  end

  test "min free space accepts zero and ignores negatives and junk" do
    var = "MYDIA_TORRENT_MIN_FREE_SPACE_GB"
    assert BuiltInTorrentEnv.load(env(%{var => "12"})).min_free_space_gb == 12
    assert BuiltInTorrentEnv.load(env(%{var => "0"})).min_free_space_gb == 0

    for bad <- ["-1", "abc"] do
      refute Map.has_key?(BuiltInTorrentEnv.load(env(%{var => bad})), :min_free_space_gb)
    end
  end

  test "priority takes a positive integer and ignores zero, negatives and junk" do
    var = "MYDIA_TORRENT_PRIORITY"
    assert BuiltInTorrentEnv.load(env(%{var => "3"})).priority == 3

    for bad <- ["0", "-1", "abc"] do
      refute Map.has_key?(BuiltInTorrentEnv.load(env(%{var => bad})), :priority)
    end
  end

  test "rate limits parse in KiB/s, and bad or out-of-range ones are left out" do
    loaded =
      BuiltInTorrentEnv.load(
        env(%{"MYDIA_TORRENT_DOWNLOAD_LIMIT" => "2048", "MYDIA_TORRENT_UPLOAD_LIMIT" => " 512 "})
      )

    assert loaded.download_limit_kib == 2048
    assert loaded.upload_limit_kib == 512

    for bad <- ["0", "15", "-5", "abc", "4194304", "1.5"],
        {var, key} <- [
          {"MYDIA_TORRENT_DOWNLOAD_LIMIT", :download_limit_kib},
          {"MYDIA_TORRENT_UPLOAD_LIMIT", :upload_limit_kib}
        ] do
      refute Map.has_key?(BuiltInTorrentEnv.load(env(%{var => bad})), key)
    end

    assert BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_UPLOAD_LIMIT" => "4194303"})).upload_limit_kib ==
             4_194_303

    assert BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_UPLOAD_LIMIT" => "16"})).upload_limit_kib ==
             16
  end

  test "enabled accepts off and ignores junk" do
    assert BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_ENABLED" => " OFF "})).enabled ==
             false

    assert BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_ENABLED" => "yes"})).enabled == true

    refute Map.has_key?(
             BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_ENABLED" => "maybe"})),
             :enabled
           )
  end

  test "through_vpn defaults to unset and reads MYDIA_TORRENT_THROUGH_VPN" do
    refute Map.has_key?(BuiltInTorrentEnv.load(env(%{})), :through_vpn)

    assert BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_THROUGH_VPN" => "false"})).through_vpn ==
             false

    assert BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_THROUGH_VPN" => "1"})).through_vpn == true

    refute Map.has_key?(
             BuiltInTorrentEnv.load(env(%{"MYDIA_TORRENT_THROUGH_VPN" => "maybe"})),
             :through_vpn
           )

    assert %Mydia.Config.Schema.BuiltInTorrent{}.through_vpn == true
  end

  describe "moved VPN keys in YAML" do
    @yaml_path "test/fixtures/loader_moved_vpn_keys.yml"

    setup do
      File.mkdir_p!(Path.dirname(@yaml_path))
      YamlMigrations.put_moved_vpn_keys([])

      on_exit(fn ->
        File.rm(@yaml_path)
        YamlMigrations.put_moved_vpn_keys([])
      end)
    end

    test "are logged at error and reach the VPN config as warnings" do
      File.write!(@yaml_path, """
      built_in_torrent:
        vpn_provider: mullvad
        listen_port: 6881
      """)

      log =
        ExUnit.CaptureLog.capture_log([level: :error], fn ->
          assert {:ok, config} = Loader.load(config_file: @yaml_path, sources: [:yaml])

          vpn =
            Mydia.Vpn.Config.from_runtime(config.vpn, nil, %{},
              moved_keys: YamlMigrations.moved_vpn_keys()
            )

          assert {:moved_config_key, "vpn_provider", "provider"} in vpn.warnings
        end)

      assert log =~ "[error]"
      assert log =~ "built_in_torrent.vpn_provider"
    end

    test "a YAML file without them clears the recorded keys" do
      YamlMigrations.put_moved_vpn_keys([{"vpn_provider", "provider"}])
      File.write!(@yaml_path, "built_in_torrent:\n  listen_port: 6881\n")

      assert {:ok, _config} = Loader.load(config_file: @yaml_path, sources: [:yaml])
      assert YamlMigrations.moved_vpn_keys() == []
    end

    test "are ignored with a warning naming each old and new key" do
      File.write!(@yaml_path, """
      built_in_torrent:
        vpn_provider: mullvad
        vpn_server_countries: Atlantis
        listen_port: 6881
      """)

      log =
        ExUnit.CaptureLog.capture_log(fn ->
          assert {:ok, config} = Loader.load(config_file: @yaml_path, sources: [:yaml])
          assert config.built_in_torrent.listen_port == 6881
          assert config.vpn.provider == nil
          assert config.vpn.enabled == false
        end)

      assert log =~ "built_in_torrent.vpn_provider"
      assert log =~ "vpn.provider"
      assert log =~ "built_in_torrent.vpn_server_countries"
      assert log =~ "vpn.server_countries"
    end

    test "no warning when none were set" do
      File.write!(
        @yaml_path,
        "built_in_torrent:\n  listen_port: 6881\nvpn:\n  provider: mullvad\n"
      )

      log =
        ExUnit.CaptureLog.capture_log(fn ->
          assert {:ok, config} = Loader.load(config_file: @yaml_path, sources: [:yaml])
          assert config.vpn.provider == "mullvad"
        end)

      refute log =~ "vpn_provider"
    end
  end

  describe "reload/1" do
    setup do
      previous = Application.fetch_env(:mydia, :runtime_config)

      on_exit(fn ->
        case previous do
          {:ok, v} -> Application.put_env(:mydia, :runtime_config, v)
          :error -> Application.delete_env(:mydia, :runtime_config)
        end
      end)
    end

    test "broadcasts the new config" do
      assert Mydia.Config.Broadcast.topic() == "config:runtime"
      Phoenix.PubSub.subscribe(Mydia.PubSub, Mydia.Config.Broadcast.topic())
      assert {:ok, _} = Loader.reload(sources: [:yaml, :env])
      assert_receive {:runtime_config_reloaded, %Mydia.Config.Schema{}}
    end

    test "skips the broadcast when the PubSub is not running (boot)" do
      Phoenix.PubSub.subscribe(Mydia.PubSub, Mydia.Config.Broadcast.topic())
      assert {:ok, _} = Loader.reload(sources: [:yaml, :env], pubsub: :not_running_pubsub)
      refute_receive {:runtime_config_reloaded, _}, 50
    end
  end
end
