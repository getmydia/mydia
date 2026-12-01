defmodule Mydia.Health.Alerts.ObservationsTest do
  use ExUnit.Case, async: true

  import ExUnit.CaptureLog

  alias Mydia.Downloads.BuiltIn.Status
  alias Mydia.Health.Alerts.Observations
  alias Mydia.Settings.LibraryPath
  alias Mydia.Vpn.Config, as: VpnConfig
  alias Mydia.Vpn.Status, as: VpnStatus

  @running %Status{engine: :running, disk: :ok}
  @built_in_id Mydia.Settings.RuntimeConfig.build_runtime_id(:download_client, "Built-in")

  defp sources(overrides) do
    Keyword.merge(
      [
        built_in_status: fn -> nil end,
        vpn_status: fn -> nil end,
        vpn_config: fn -> nil end,
        client_status: fn -> %{"c1" => %{status: :healthy}} end,
        indexer_status: fn -> %{"i1" => %{status: :healthy}} end,
        library_paths: fn -> [] end,
        dir?: fn _ -> true end
      ],
      overrides
    )
  end

  defp gather(overrides), do: Observations.gather(sources(overrides))

  # The built-in client running with torrents through a VPN in state `vpn`.
  defp tunneled(vpn, tunnel_torrents? \\ true) do
    [
      built_in_status: fn -> @running end,
      vpn_status: fn -> %VpnStatus{vpn: vpn, leak: %{torrent: :ok, proxy: :ok}} end,
      vpn_config: fn -> %VpnConfig{enabled?: true, tunnel_torrents?: tunnel_torrents?} end
    ]
  end

  defp failing_keys(obs), do: for({k, v} <- obs, v != nil, do: k)

  test "all clear yields no failing keys" do
    obs = gather([])
    assert failing_keys(obs) == []

    for key <- [
          :built_in_blocked,
          :vpn_down,
          :built_in_low_disk,
          :all_download_clients_down,
          :all_indexers_down,
          :vpn_config_moved
        ] do
      assert Map.has_key?(obs, key)
    end
  end

  test "built-in VPN down is blocked with the VPN's description, and alerts once" do
    obs = gather(tunneled({:down, :vpn_down}))

    assert %{detail: detail, fix_path: "/admin/clients"} = obs.built_in_blocked
    assert detail == VpnStatus.describe(:vpn_down)
    assert obs.vpn_down == nil
  end

  test "a missing SYS_ADMIN is an immediate vpn_down with the fix" do
    obs =
      gather(
        vpn_status: fn -> %VpnStatus{vpn: {:down, :missing_sys_admin}} end,
        vpn_config: fn -> %VpnConfig{enabled?: true, tunnel_torrents?: false} end
      )

    assert %{immediate: true, detail: detail} = obs.vpn_down
    assert detail =~ "SYS_ADMIN"
  end

  test "an unusable vpn-exec and a root Mydia are immediate vpn_down with the fix" do
    for {reason, fix} <- [vpn_exec_unusable: "no-new-privileges", mydia_is_root: "PUID"] do
      obs =
        gather(
          vpn_status: fn -> %VpnStatus{vpn: {:down, reason}} end,
          vpn_config: fn -> %VpnConfig{enabled?: true, tunnel_torrents?: false} end
        )

      assert %{immediate: true, detail: detail} = obs.vpn_down, inspect(reason)
      assert detail =~ fix
    end
  end

  test "an unreachable VPN is not immediate" do
    obs =
      gather(
        vpn_status: fn -> %VpnStatus{vpn: {:down, :vpn_unreachable}} end,
        vpn_config: fn -> %VpnConfig{enabled?: true, tunnel_torrents?: false} end
      )

    assert %{immediate: false} = obs.vpn_down
  end

  test "built-in connecting counts as blocked" do
    obs = gather(tunneled(:connecting))
    assert obs.built_in_blocked
  end

  test "a VPN down while torrents are not tunneled is its own alert" do
    obs = gather(tunneled({:down, :vpn_down}, false))

    assert obs.built_in_blocked == nil
    assert %{detail: detail, fix_path: "/admin/settings#vpn-settings-row"} = obs.vpn_down
    assert detail == VpnStatus.describe(:vpn_down)
  end

  test "a failed proxy leak check is a VPN alert, not a built-in one" do
    obs =
      gather(
        Keyword.merge(
          tunneled(:connecting),
          vpn_status: fn ->
            %VpnStatus{
              vpn: {:up, %{provider: "p", public_ip: "203.0.113.9", tunnel_ip: "10.2.0.2"}},
              leak: %{torrent: :ok, proxy: {:error, :proxy_leak_detected}}
            }
          end
        )
      )

    assert obs.built_in_blocked == nil
    assert %{detail: detail} = obs.vpn_down
    assert detail =~ "Proxy leak check failed"
  end

  test "VPN keys moved out of built_in_torrent in the YAML file are an alert" do
    config = %VpnConfig{warnings: [{:moved_config_key, "vpn_provider", "provider"}]}
    obs = gather(vpn_config: fn -> config end)

    assert %{detail: detail, fix_path: "/admin/settings#vpn-settings-row"} =
             obs.vpn_config_moved

    assert detail == VpnStatus.describe({:moved_config_key, "vpn_provider", "provider"})
  end

  test "other VPN config warnings raise no moved-key alert" do
    config = %VpnConfig{warnings: [{:reserved_variable, "DNS_SERVER"}]}
    assert gather(vpn_config: fn -> config end).vpn_config_moved == nil
  end

  test "the VPN up and verified is clear" do
    obs =
      gather(
        vpn_status: fn ->
          %VpnStatus{
            vpn: {:up, %{provider: "p", public_ip: "203.0.113.9", tunnel_ip: "10.2.0.2"}},
            leak: %{torrent: :skipped, proxy: :ok}
          }
        end
      )

    assert obs.vpn_down == nil
  end

  test "built-in running is clear" do
    obs = gather(built_in_status: fn -> @running end)
    assert obs.built_in_blocked == nil
  end

  test "built-in not running is clear" do
    obs = gather(built_in_status: fn -> nil end)
    assert obs.built_in_blocked == nil
    assert obs.built_in_low_disk == nil
  end

  test "low disk" do
    status = %{@running | disk: {:low, %{free: "1 GB", reserve: "5 GB"}}}
    obs = gather(built_in_status: fn -> status end)

    assert %{detail: detail, fix_path: "/admin/clients"} = obs.built_in_low_disk
    assert detail =~ "1 GB"
    assert detail =~ "5 GB"
  end

  test "all clients unhealthy is fatal" do
    obs =
      gather(
        client_status: fn -> %{"a" => %{status: :unhealthy}, "b" => %{status: :unhealthy}} end
      )

    assert %{fix_path: "/admin/clients"} = obs.all_download_clients_down
  end

  test "one healthy client is not fatal" do
    obs =
      gather(client_status: fn -> %{"a" => %{status: :unhealthy}, "b" => %{status: :healthy}} end)

    assert obs.all_download_clients_down == nil
  end

  test "unknown clients are not fatal" do
    obs =
      gather(client_status: fn -> %{"a" => %{status: :unhealthy}, "b" => %{status: :unknown}} end)

    assert obs.all_download_clients_down == nil
  end

  test "no enabled clients is not fatal" do
    assert gather(client_status: fn -> %{} end).all_download_clients_down == nil

    assert gather(client_status: fn -> %{"a" => %{status: :disabled}} end).all_download_clients_down ==
             nil
  end

  test "built-in as the only client is reported once" do
    blocked = tunneled({:down, :vpn_down})

    obs =
      gather(
        blocked ++
          [
            client_status: fn ->
              %{@built_in_id => %{status: :unhealthy}, "off" => %{status: :disabled}}
            end
          ]
      )

    assert obs.built_in_blocked
    assert obs.all_download_clients_down == nil

    obs =
      gather(
        blocked ++
          [
            client_status: fn ->
              %{"a" => %{status: :unhealthy}, "b" => %{status: :unhealthy}}
            end
          ]
      )

    assert obs.built_in_blocked
    assert obs.all_download_clients_down
  end

  test "a blocked built-in does not hide a single unhealthy external client" do
    obs =
      gather(
        tunneled({:down, :vpn_down}) ++
          [client_status: fn -> %{"external" => %{status: :unhealthy}} end]
      )

    assert obs.built_in_blocked
    assert obs.all_download_clients_down
  end

  test "all indexers unhealthy is fatal, Cardigann included" do
    obs =
      gather(
        indexer_status: fn ->
          %{"i1" => %{status: :unhealthy}, "cardigann:x" => %{status: :unhealthy}}
        end
      )

    assert %{fix_path: "/admin/indexers"} = obs.all_indexers_down

    obs =
      gather(
        indexer_status: fn ->
          %{"i1" => %{status: :unhealthy}, "cardigann:x" => %{status: :healthy}}
        end
      )

    assert obs.all_indexers_down == nil
  end

  test "missing local root" do
    path = %LibraryPath{id: "lp1", path: "/nonexistent-root", disabled: false}
    obs = gather(library_paths: fn -> [path] end, dir?: fn _ -> false end)

    assert %{detail: detail, fix_path: "/admin/library-paths"} =
             obs[{:library_root_missing, "lp1"}]

    assert detail =~ "/nonexistent-root"
  end

  test "an unresponsive local root is reported as not responding" do
    path = %LibraryPath{id: "lp1", path: "/mnt/hung", disabled: false}
    obs = gather(library_paths: fn -> [path] end, dir?: fn _ -> :timeout end)

    assert %{detail: detail} = obs[{:library_root_missing, "lp1"}]
    assert detail =~ "/mnt/hung"
    assert detail =~ "not responding"
  end

  test "present local root is not reported" do
    path = %LibraryPath{id: "lp1", path: "/present", disabled: false}
    obs = gather(library_paths: fn -> [path] end, dir?: fn _ -> true end)
    refute Map.has_key?(obs, {:library_root_missing, "lp1"})
  end

  test "s3 and disabled roots are skipped" do
    paths = [
      %LibraryPath{id: "s3", path: "s3://backend/prefix", disabled: false},
      %LibraryPath{id: "off", path: "/gone", disabled: true}
    ]

    obs = gather(library_paths: fn -> paths end, dir?: fn _ -> false end)
    assert failing_keys(obs) == []
  end

  test "a raising source is treated as clear" do
    log =
      capture_log(fn ->
        obs =
          gather(
            client_status: fn -> raise "boom" end,
            indexer_status: fn -> %{"i1" => %{status: :unhealthy}} end
          )

        assert obs.all_download_clients_down == nil
        assert obs.all_indexers_down
      end)

    assert log =~ "boom"
  end
end
