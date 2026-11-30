defmodule Mydia.Downloads.BuiltIn.ManagerTest do
  # Not async: the trees it starts register Status and Engine under their
  # module names, and the runtime entry is a global persistent_term.
  use ExUnit.Case, async: false

  import ExUnit.CaptureLog

  alias Mydia.Config.Schema.BuiltInTorrent
  alias Mydia.Downloads.BuiltIn
  alias Mydia.Downloads.BuiltIn.{Config, Manager, Settings, Status}
  alias Mydia.Vpn.Status, as: VpnStatus

  @fake Path.expand("../../../support/fixtures/fake_rqbit.sh", __DIR__)
  @fake_vpn_exec Path.expand("../../../support/fixtures/fake_vpn_exec.sh", __DIR__)

  describe "summarize_clients/1" do
    test "keeps every client type and flags a taken name, enabled or not" do
      clients = [
        %{name: "SAB", type: :sabnzbd, enabled: true},
        %{name: " built-IN ", type: :sabnzbd, enabled: false}
      ]

      assert {[:sabnzbd, :sabnzbd], true} = Manager.summarize_clients(clients)

      assert {[:transmission], false} =
               Manager.summarize_clients([%{name: "T", type: :transmission, enabled: true}])
    end

    test "a disabled client still means an existing install" do
      assert {[:qbittorrent], false} =
               Manager.summarize_clients([%{name: "qb", type: :qbittorrent, enabled: false}])
    end

    test "no clients is a new install" do
      assert {[], false} = Manager.summarize_clients([])
    end
  end

  describe "retry_delay/2" do
    test "backs off 5s, 30s, then every 60s" do
      delays = Manager.retry_delays()

      assert Enum.map(1..5, &Manager.retry_delay(delays, &1)) == [
               5_000,
               30_000,
               60_000,
               60_000,
               60_000
             ]
    end
  end

  describe "remember/1" do
    @describetag :tmp_dir

    test "an enabled client is recorded in its state directory", %{tmp_dir: dir} do
      config = %Config{enabled?: true, state_dir: Path.join(dir, "rqbit")}
      assert :ok = Manager.remember(config)
      assert File.regular?(Config.marker_path(config))
    end

    test "an explicit false forgets it", %{tmp_dir: dir} do
      config = %Config{enabled?: false, explicit: false, state_dir: dir}
      File.write!(Config.marker_path(config), "")
      assert :ok = Manager.remember(config)
      refute File.exists?(Config.marker_path(config))
    end

    test "a client off for any other reason keeps the record", %{tmp_dir: dir} do
      config = %Config{enabled?: false, explicit: nil, state_dir: dir}
      File.write!(Config.marker_path(config), "")
      assert :ok = Manager.remember(config)
      assert File.regular?(Config.marker_path(config))
    end

    @tag :capture_log
    test "an unwritable state directory is not fatal", %{tmp_dir: dir} do
      blocker = Path.join(dir, "file")
      File.write!(blocker, "")
      assert :ok = Manager.remember(%Config{enabled?: true, state_dir: blocker})
    end
  end

  describe "applying config" do
    @describetag :tmp_dir
    @describetag :capture_log

    setup %{tmp_dir: dir} do
      instances = :"instances_#{System.unique_integer([:positive])}"
      start_supervised!({DynamicSupervisor, name: instances, strategy: :one_for_one})

      section = %BuiltInTorrent{
        enabled: true,
        download_path: Path.join(dir, "downloads"),
        state_path: Path.join(dir, "rqbit"),
        listen_port: 6881,
        api_port: 39_031
      }

      {:ok, store} =
        Agent.start_link(fn -> %{built_in_torrent: section, vpn: %Mydia.Config.Schema.Vpn{}} end)

      on_exit(&BuiltIn.clear_runtime/0)

      %{instances: instances, store: store}
    end

    defp start_manager(ctx, extra \\ []) do
      name = :"manager_#{System.unique_integer([:positive])}"

      opts =
        Keyword.merge(
          [
            name: name,
            instances: ctx.instances,
            runtime_fun: fn -> Agent.get(ctx.store, & &1) end,
            env_fun: fn -> %{} end,
            clients_fun: fn -> {[], false} end,
            rqbit_path: @fake,
            vpn_exec_path: @fake_vpn_exec
          ],
          extra
        )

      start_supervised!({Manager, opts})
      # init applies in handle_continue; a call returns after it.
      Manager.await_applied(name)
      name
    end

    # Keys with a `vpn_` prefix go to the vpn section, without the prefix.
    defp set(ctx, changes) do
      {vpn, torrent} =
        Enum.split_with(changes, fn {key, _} ->
          String.starts_with?(Atom.to_string(key), "vpn_")
        end)

      vpn =
        for {key, value} <- vpn,
            do:
              {key
               |> Atom.to_string()
               |> String.replace_prefix("vpn_", "")
               |> String.to_existing_atom(), value}

      Agent.update(ctx.store, fn runtime ->
        %{
          runtime
          | built_in_torrent: struct!(runtime.built_in_torrent, torrent),
            vpn: struct!(runtime.vpn, vpn)
        }
      end)
    end

    defp instance_pids(ctx) do
      for {_, pid, _, _} <- DynamicSupervisor.which_children(ctx.instances), do: pid
    end

    defp reload(manager) do
      send(manager, {:runtime_config_reloaded, :ignored})
      # Messages from one sender arrive in order, so the reload is handled first.
      Manager.await_applied(manager)
    end

    # Holding Status's registered name makes the tree fail to start, until
    # the returned process is sent :stop.
    defp block_status_name do
      blocker = spawn(fn -> receive do: (:stop -> :ok) end)
      Process.register(blocker, Status)
      on_exit(fn -> Process.exit(blocker, :kill) end)
      blocker
    end

    defp broadcast_vpn(status),
      do: Phoenix.PubSub.broadcast(Mydia.PubSub, VpnStatus.topic(), {:vpn_status, status})

    defp wait_until(fun, tries \\ 100) do
      cond do
        fun.() -> true
        tries == 0 -> false
        true -> Process.sleep(20) && wait_until(fun, tries - 1)
      end
    end

    test "starts the tree and publishes the runtime entry", ctx do
      manager = start_manager(ctx)

      assert [_pid] = instance_pids(ctx)
      assert %Config{enabled?: true, port: 6881} = Manager.await_applied(manager)
      assert %BuiltIn.Runtime{api_port: 39_031} = BuiltIn.runtime()
      assert Process.whereis(Mydia.Downloads.BuiltIn.Engine)
      assert Process.whereis(Status)
    end

    test "a reload with an unchanged section leaves the instance alone", ctx do
      manager = start_manager(ctx)
      [pid] = instance_pids(ctx)
      runtime = BuiltIn.runtime()

      reload(manager)

      assert [^pid] = instance_pids(ctx)
      assert BuiltIn.runtime() == runtime
    end

    test "a new disk reserve reaches the runtime entry without a restart", ctx do
      manager = start_manager(ctx)
      [pid] = instance_pids(ctx)
      runtime = BuiltIn.runtime()

      set(ctx, min_free_space_gb: 12)
      reload(manager)

      assert [^pid] = instance_pids(ctx)
      new_runtime = BuiltIn.runtime()
      assert new_runtime.config.min_free_space_bytes == 12_000_000_000
      refute new_runtime.config.min_free_space_bytes == runtime.config.min_free_space_bytes
      assert new_runtime.api_port == runtime.api_port
      assert new_runtime.credentials == runtime.credentials
      assert %Config{min_free_space_bytes: 12_000_000_000} = Manager.await_applied(manager)
    end

    test "a seeding-only reload refreshes the runtime without restarting the engine", ctx do
      manager = start_manager(ctx)
      [pid] = instance_pids(ctx)
      %BuiltIn.Runtime{api_port: api_port, credentials: creds} = BuiltIn.runtime()

      set(ctx, seed_ratio: 1.5, seed_time: 30, seed_goal_action: "remove")
      reload(manager)

      assert [^pid] = instance_pids(ctx)
      runtime = BuiltIn.runtime()
      assert runtime.api_port == api_port
      assert runtime.credentials == creds
      assert runtime.config.seed_ratio == 1.5
      assert runtime.config.seed_goal_action == :remove
      assert %{action: :remove} = BuiltIn.seeding_target()
      assert %Config{seed_ratio: 1.5} = Manager.await_applied(manager)
    end

    # Speed limits reach rqbit as command-line flags, so only a restart applies them.
    test "a new speed limit replaces the instance", ctx do
      manager = start_manager(ctx)
      [pid] = instance_pids(ctx)

      set(ctx, upload_limit_kib: 64)
      reload(manager)

      assert [new_pid] = instance_pids(ctx)
      refute new_pid == pid
      assert %Config{upload_limit_bps: 65_536} = Manager.await_applied(manager)
    end

    test "a VPN field edited while the VPN is off leaves the instance alone", ctx do
      manager = start_manager(ctx)
      [pid] = instance_pids(ctx)
      runtime = BuiltIn.runtime()

      set(ctx, vpn_provider: "protonvpn", vpn_server_countries: "Atlantis")
      reload(manager)

      assert [^pid] = instance_pids(ctx)
      # The runtime entry now carries the reloaded config, with the same engine address.
      assert %{api_port: api_port, credentials: credentials} = BuiltIn.runtime()
      assert {api_port, credentials} == {runtime.api_port, runtime.credentials}
    end

    test "a new listen port replaces the instance and the runtime entry", ctx do
      manager = start_manager(ctx)
      [pid] = instance_pids(ctx)
      runtime = BuiltIn.runtime()

      set(ctx, listen_port: 6999)
      reload(manager)

      assert [new_pid] = instance_pids(ctx)
      refute new_pid == pid
      refute Process.alive?(pid)
      assert %BuiltIn.Runtime{config: %Config{port: 6999}} = new_runtime = BuiltIn.runtime()
      refute new_runtime.credentials == runtime.credentials
      assert %Config{port: 6999} = Manager.await_applied(manager)
    end

    test "disabling the client stops the instance and clears the runtime", ctx do
      manager = start_manager(ctx)
      [pid] = instance_pids(ctx)

      set(ctx, enabled: false)
      reload(manager)

      assert instance_pids(ctx) == []
      refute Process.alive?(pid)
      assert BuiltIn.runtime() == nil
    end

    test "apply_now/1 re-reads the section", ctx do
      manager = start_manager(ctx)
      set(ctx, listen_port: 7001)
      assert :ok = Manager.apply_now(manager)
      assert %Config{port: 7001} = Manager.await_applied(manager)
    end

    # The VPN runs in its own tree (`Mydia.Vpn.Manager`); a tunneled engine
    # follows its status through `VpnGate`.
    test "turning the VPN on replaces the tree with a tunneled one", ctx do
      manager = start_manager(ctx)
      [pid] = instance_pids(ctx)

      set(ctx, vpn_enabled: true, vpn_provider: "mullvad")
      reload(manager)

      assert [new_pid] = instance_pids(ctx)
      refute new_pid == pid
      assert %Config{tunnel?: true, vpn_interface: "tun0"} = Manager.await_applied(manager)
    end

    test "a tunneled engine starts when the VPN is verified and stops when it goes down", ctx do
      set(ctx, vpn_enabled: true, vpn_provider: "mullvad")
      start_manager(ctx)
      assert Process.whereis(Mydia.Downloads.BuiltIn.VpnGate)

      up = {:up, %{provider: "mullvad", public_ip: "203.0.113.5", tunnel_ip: "10.2.0.2"}}
      broadcast_vpn(%VpnStatus{vpn: up, leak: %{torrent: :ok, proxy: :ok}, port: {:static, 6881}})
      assert wait_until(fn -> Status.get().engine == :running end)

      broadcast_vpn(%VpnStatus{vpn: {:down, :vpn_down}})
      assert wait_until(fn -> Status.get().engine == {:stopped, :vpn_down} end)
    end

    test "with torrents off the tunnel, a VPN going down leaves the engine running", ctx do
      set(ctx, vpn_enabled: true, vpn_provider: "mullvad", through_vpn: false)
      start_manager(ctx)
      refute Process.whereis(Mydia.Downloads.BuiltIn.VpnGate)
      assert wait_until(fn -> Status.get().engine == :running end)

      broadcast_vpn(%VpnStatus{vpn: {:down, :vpn_down}})
      Process.sleep(100)
      assert Status.get().engine == :running
    end

    test "with torrents kept off the tunnel, turning the VPN on changes nothing", ctx do
      set(ctx, through_vpn: false)
      manager = start_manager(ctx)
      [pid] = instance_pids(ctx)

      set(ctx, vpn_enabled: true, vpn_provider: "mullvad")
      reload(manager)

      assert [^pid] = instance_pids(ctx)
      assert %Config{tunnel?: false} = Manager.await_applied(manager)
    end

    test "changing only a VPN setting leaves a tunneled instance alone", ctx do
      set(ctx, vpn_enabled: true, vpn_provider: "mullvad", vpn_type: "wireguard")
      manager = start_manager(ctx)
      [pid] = instance_pids(ctx)

      set(ctx, vpn_provider: "protonvpn")
      reload(manager)

      assert [^pid] = instance_pids(ctx)
    end

    test "a tree that fails to start is reported and retried until it starts", ctx do
      blocker = block_status_name()

      log =
        capture_log(fn ->
          manager = start_manager(ctx, retry_delays: [50, 50])

          assert Manager.await_applied(manager) == nil
          assert instance_pids(ctx) == []
          assert BuiltIn.runtime() == nil

          assert %Config{warnings: warnings} = config = Manager.current(manager)

          assert [{:start_failed, _reason}] =
                   Enum.filter(warnings, &match?({:start_failed, _}, &1))

          assert {:start_failed, _} = Settings.off_reason(config, %{enabled: :database})

          send(blocker, :stop)
          assert wait_until(fn -> instance_pids(ctx) != [] end)

          assert %Config{enabled?: true} = Manager.await_applied(manager)
          assert %BuiltIn.Runtime{} = BuiltIn.runtime()
          refute Enum.any?(Manager.current(manager).warnings, &match?({:start_failed, _}, &1))
        end)

      assert log =~ "built-in torrent client not started"
      assert log =~ "retrying in"
    end

    test "a config change stops the retries of a tree that failed", ctx do
      blocker = block_status_name()

      capture_log(fn ->
        manager = start_manager(ctx, retry_delays: [50])
        assert Manager.await_applied(manager) == nil

        set(ctx, enabled: false)
        reload(manager)
        send(blocker, :stop)
        Process.sleep(200)

        assert instance_pids(ctx) == []
        assert Manager.await_applied(manager) == nil
        refute Enum.any?(Manager.current(manager).warnings, &match?({:start_failed, _}, &1))
      end)
    end

    test "current/1 keeps the evaluated config while the client is off", ctx do
      # Wanted, but off because another client holds the reserved name.
      manager = start_manager(ctx, clients_fun: fn -> {[:sabnzbd], true} end)

      assert %Config{enabled?: false, warnings: warnings} = Manager.current(manager)
      assert {:reserved_name_taken} in warnings
      assert instance_pids(ctx) == []
    end

    test "current/1 answers without the GenServer while it is busy", ctx do
      manager = start_manager(ctx)
      :ok = :sys.suspend(manager)

      task = Task.async(fn -> Manager.current(manager) end)
      assert %Config{enabled?: true} = Task.await(task, 500)

      :ok = :sys.resume(manager)
    end

    test "current/1 is nil before any evaluation and after a raising build", ctx do
      assert Manager.current(:never_started_manager) == nil

      capture_log(fn ->
        manager = start_manager(ctx, runtime_fun: fn -> raise "boom" end)
        assert Manager.current(manager) == nil
      end)
    end

    test "a raising runtime_fun leaves the manager up with no instance", ctx do
      log =
        capture_log(fn ->
          manager = start_manager(ctx, runtime_fun: fn -> raise "boom" end)
          assert Manager.await_applied(manager) == nil
          assert Process.alive?(Process.whereis(manager))
        end)

      assert log =~ "boom"
      assert instance_pids(ctx) == []
      assert BuiltIn.runtime() == nil
    end
  end
end
