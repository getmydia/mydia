defmodule Mydia.Vpn.ManagerTest do
  # Not async: the trees it starts register Mydia.Vpn.Status and Mydia.Vpn.Gate
  # under their module names, and proxy readiness is a global persistent_term.
  use ExUnit.Case, async: false

  import ExUnit.CaptureLog

  alias Mydia.Config.Schema.BuiltInTorrent
  alias Mydia.Config.Schema.Vpn, as: VpnSection
  alias Mydia.Vpn.{Config, Gate, Manager, SettingsFile, Status}

  @moduletag :tmp_dir
  @moduletag :capture_log

  setup %{tmp_dir: dir} do
    instances = :"vpn_instances_#{System.unique_integer([:positive])}"
    start_supervised!({DynamicSupervisor, name: instances, strategy: :one_for_one})

    # The built-in client is off: the VPN runs without it.
    torrent = %BuiltInTorrent{
      enabled: false,
      download_path: Path.join(dir, "downloads"),
      listen_port: 6881
    }

    vpn = %VpnSection{enabled: true, provider: "mullvad", type: "wireguard"}

    {:ok, store} = Agent.start_link(fn -> %{built_in_torrent: torrent, vpn: vpn} end)
    on_exit(fn -> Mydia.Vpn.put_proxy_ready(false) end)

    %{instances: instances, store: store, gluetun_dir: Path.join(dir, "gluetun")}
  end

  defp start_manager(ctx, extra \\ []) do
    name = :"vpn_manager_#{System.unique_integer([:positive])}"

    opts =
      Keyword.merge(
        [
          name: name,
          instances: ctx.instances,
          runtime_fun: fn -> Agent.get(ctx.store, & &1) end,
          env_fun: fn -> %{} end,
          gluetun_dir: ctx.gluetun_dir
        ],
        extra
      )

    start_supervised!({Manager, opts})
    Manager.await_applied(name)
    name
  end

  defp set(ctx, section, changes) do
    Agent.update(ctx.store, fn runtime ->
      Map.update!(runtime, section, &struct!(&1, changes))
    end)
  end

  defp reload(manager) do
    send(manager, {:runtime_config_reloaded, :ignored})
    Manager.await_applied(manager)
  end

  defp instance_pids(ctx) do
    for {_, pid, _, _} <- DynamicSupervisor.which_children(ctx.instances), do: pid
  end

  defp settings_file(ctx), do: Path.join([ctx.gluetun_dir, "settings", "settings.env"])

  test "with the built-in client off, an enabled VPN starts its own tree", ctx do
    manager = start_manager(ctx)

    assert [_pid] = instance_pids(ctx)
    assert %Config{enabled?: true, provider: "mullvad"} = Manager.await_applied(manager)
    assert Process.whereis(Status)
    assert Process.whereis(Gate)

    content = File.read!(settings_file(ctx))
    assert content =~ "VPN_ENABLED=true\n"
    assert content =~ "VPN_SERVICE_PROVIDER=mullvad\n"
    assert :sys.get_state(Gate).expected_hash == SettingsFile.hash(content)
  end

  test "current/1 and Mydia.Vpn.status/0 read the running VPN", ctx do
    manager = start_manager(ctx)

    assert %Config{enabled?: true, tunnel_torrents?: true, port: 6881} = Manager.current(manager)
    assert %Status{} = Mydia.Vpn.status()
  end

  test "a disabled VPN starts nothing and writes VPN_ENABLED=false", ctx do
    set(ctx, :vpn, enabled: false)
    manager = start_manager(ctx)

    assert instance_pids(ctx) == []
    assert Manager.await_applied(manager) == nil
    assert File.read!(settings_file(ctx)) == "VPN_ENABLED=false\n"
    refute Mydia.Vpn.proxy_ready?()
  end

  test "YAML keys moved out of built_in_torrent are warnings on the config", ctx do
    set(ctx, :vpn, enabled: false)
    manager = start_manager(ctx, moved_keys_fun: fn -> [{"vpn_provider", "provider"}] end)

    assert %Config{warnings: warnings} = Manager.current(manager)
    assert {:moved_config_key, "vpn_provider", "provider"} in warnings
  end

  test "a reload changing only the provider replaces the tree", ctx do
    manager = start_manager(ctx)
    [pid] = instance_pids(ctx)
    old_hash = :sys.get_state(Gate).expected_hash

    set(ctx, :vpn, provider: "protonvpn")
    reload(manager)

    assert [new_pid] = instance_pids(ctx)
    refute new_pid == pid
    content = File.read!(settings_file(ctx))
    assert content =~ "VPN_SERVICE_PROVIDER=protonvpn\n"
    assert :sys.get_state(Gate).expected_hash == SettingsFile.hash(content)
    refute :sys.get_state(Gate).expected_hash == old_hash
  end

  test "a reload changing only the download path leaves the tree alone", ctx do
    manager = start_manager(ctx)
    [pid] = instance_pids(ctx)

    set(ctx, :built_in_torrent, download_path: Path.join(ctx.tmp_dir, "elsewhere"))
    reload(manager)

    assert [^pid] = instance_pids(ctx)
  end

  test "through_vpn reaches the settings file", ctx do
    manager = start_manager(ctx)
    assert File.read!(settings_file(ctx)) =~ "TUNNEL_TORRENTS=1\n"
    [pid] = instance_pids(ctx)

    set(ctx, :built_in_torrent, through_vpn: false)
    reload(manager)

    assert File.read!(settings_file(ctx)) =~ "TUNNEL_TORRENTS=0\n"
    assert [new_pid] = instance_pids(ctx)
    refute new_pid == pid
    assert %Config{tunnel_torrents?: false} = Manager.await_applied(manager)
  end

  test "turning the VPN off stops the tree and clears proxy readiness", ctx do
    manager = start_manager(ctx)
    [pid] = instance_pids(ctx)
    Mydia.Vpn.put_proxy_ready(true)

    set(ctx, :vpn, enabled: false)
    reload(manager)

    assert instance_pids(ctx) == []
    refute Process.alive?(pid)
    refute Mydia.Vpn.proxy_ready?()
    assert File.read!(settings_file(ctx)) == "VPN_ENABLED=false\n"
  end

  test "a failed settings write is a warning, and the gate stays gated", ctx do
    blocker = Path.join(ctx.tmp_dir, "blocker")
    File.write!(blocker, "")
    manager = start_manager(ctx, gluetun_dir: blocker)

    config = Manager.await_applied(manager)
    assert {:vpn_settings_write_failed, :enotdir} in Status.get().warnings
    expected = SettingsFile.hash(SettingsFile.render(config, %{}))
    assert :sys.get_state(Gate).expected_hash == expected
  end

  test "a raising runtime_fun leaves the manager up with no tree", ctx do
    log =
      capture_log(fn ->
        manager = start_manager(ctx, runtime_fun: fn -> raise "boom" end)
        assert Manager.await_applied(manager) == nil
        assert Process.alive?(Process.whereis(manager))
      end)

    assert log =~ "boom"
    assert instance_pids(ctx) == []
  end
end
