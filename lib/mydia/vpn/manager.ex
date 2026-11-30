defmodule Mydia.Vpn.Manager do
  @moduledoc """
  Decides whether the built-in VPN runs, and with which settings, and applies
  changes without restarting Mydia. It runs whether or not the built-in
  torrent client is enabled.

  It builds `Mydia.Vpn.Config` from the layered runtime config (the `vpn`
  section, `built_in_torrent.through_vpn` and `built_in_torrent.listen_port`),
  writes the settings file for the root-side gluetun loop and, while the VPN is
  enabled, runs one `Mydia.Vpn.Supervisor` tree under the
  `Mydia.Vpn.Instances` `DynamicSupervisor`. It then listens on
  `Mydia.Config.Broadcast.topic/0`: after every reload it rebuilds the config
  and, only when `Config.restart_key/1` differs from the running one, replaces
  the tree. A fresh tree means a fresh gate, so a new setting always waits for
  the root loop to apply it before the VPN reads as up again. Proxy readiness
  is cleared whenever a tree is removed.

  Nothing here may take the application down: a failure is logged and the
  manager keeps running. A tree that fails to start leaves the VPN off with a
  `{:start_failed, reason}` warning on `current/1`, and is retried after 5s,
  30s and then every minute until one starts or the config changes.

  Options (tests override all of them): `:name`, `:instances` (the
  `DynamicSupervisor`), `:runtime_fun` (returns the runtime config),
  `:env_fun` (returns the environment map), `:moved_keys_fun` (returns the
  moved YAML keys, `YamlMigrations.moved_vpn_keys/0`), `:gluetun_dir` and
  `:retry_delays` (the start retry schedule in ms; the last one repeats).
  """

  use GenServer
  require Logger

  alias Mydia.Config.Broadcast
  alias Mydia.Vpn.{Config, SettingsFile, Status}

  @instances Mydia.Vpn.Instances
  @call_timeout_ms 30_000
  @retry_ms 1_000
  @start_retry_delays [5_000, 30_000, 60_000]

  def start_link(opts \\ []),
    do: GenServer.start_link(__MODULE__, opts, name: Keyword.get(opts, :name, __MODULE__))

  @doc """
  The config last evaluated, whether the VPN is on or off. Nil before the
  first successful evaluation. Reads a `:persistent_term`, never the GenServer.
  """
  @spec current(atom()) :: Config.t() | nil
  def current(server \\ __MODULE__), do: :persistent_term.get({__MODULE__, server}, nil)

  @doc """
  Waits until the manager has handled every message sent before the call, then
  returns the config of the running tree (nil when none runs).
  """
  @spec await_applied(GenServer.server()) :: Config.t() | nil
  def await_applied(server \\ __MODULE__), do: GenServer.call(server, :current, @call_timeout_ms)

  @doc "Re-reads the runtime config and applies it now."
  @spec apply_now(GenServer.server()) :: :ok
  def apply_now(server \\ __MODULE__), do: GenServer.call(server, :apply, @call_timeout_ms)

  @impl true
  def init(opts) do
    Phoenix.PubSub.subscribe(Mydia.PubSub, Broadcast.topic())

    state = %{
      name: Keyword.get(opts, :name, __MODULE__),
      instances: Keyword.get(opts, :instances, @instances),
      runtime_fun: Keyword.get(opts, :runtime_fun, &Mydia.Settings.get_runtime_config/0),
      env_fun: Keyword.get(opts, :env_fun, &System.get_env/0),
      gluetun_dir: Keyword.get(opts, :gluetun_dir),
      moved_keys_fun:
        Keyword.get(opts, :moved_keys_fun, &Mydia.Config.Loader.YamlMigrations.moved_vpn_keys/0),
      retry_delays: Keyword.get(opts, :retry_delays, @start_retry_delays),
      instances_ref: nil,
      current: nil,
      failed_key: nil,
      start_failures: 0,
      retry: nil
    }

    {:ok, state, {:continue, :apply}}
  end

  @impl true
  def handle_continue(:apply, state), do: {:noreply, safe_apply(state)}

  @impl true
  def handle_call(:current, _from, state), do: {:reply, state.current, state}
  def handle_call(:apply, _from, state), do: {:reply, :ok, safe_apply(state)}

  @impl true
  def handle_info({:runtime_config_reloaded, _config}, state), do: {:noreply, safe_apply(state)}

  # The instances supervisor gave up and was restarted empty: start over.
  def handle_info({:DOWN, ref, :process, _pid, reason}, %{instances_ref: ref} = state) do
    Logger.error("built-in VPN instances stopped: #{inspect(reason)}")
    Mydia.Vpn.put_proxy_ready(false)
    Process.send_after(self(), :retry, @retry_ms)
    {:noreply, %{state | instances_ref: nil, current: nil}}
  end

  def handle_info(:retry, state), do: {:noreply, safe_apply(state)}

  def handle_info({:retry_start, token}, %{retry: token} = state),
    do: {:noreply, safe_apply(%{state | retry: nil})}

  def handle_info({:retry_start, _stale}, state), do: {:noreply, state}
  def handle_info(_message, state), do: {:noreply, state}

  # A failure keeps whatever already runs: a broken reload must not stop a
  # working VPN, and at boot nothing runs yet.
  defp safe_apply(state) do
    apply_config(state)
  rescue
    e ->
      Logger.error("built-in VPN config not applied: #{Exception.message(e)}")
      state
  catch
    kind, reason ->
      Logger.error("built-in VPN config not applied: #{inspect({kind, reason})}")
      state
  end

  defp apply_config(state) do
    state = monitor_instances(state)
    env = state.env_fun.()
    config = build_config(state, env)

    # From render, not from the write: a failed write still gates the tunnel,
    # which then reports :vpn_apply_timeout instead of running unverified.
    expected_hash = SettingsFile.hash(SettingsFile.render(config, env))
    config = %{config | warnings: config.warnings ++ write_settings(config, env)}
    :persistent_term.put({__MODULE__, state.name}, config)

    if unchanged?(state, config),
      do: %{state | current: if(config.enabled?, do: config)},
      else: restart(state, config, expected_hash)
  end

  defp build_config(state, env) do
    runtime = state.runtime_fun.()
    torrent = runtime.built_in_torrent

    config =
      Config.from_runtime(runtime.vpn, torrent.through_vpn, env,
        port: torrent.listen_port,
        api_port: torrent.api_port,
        moved_keys: state.moved_keys_fun.()
      )

    if state.gluetun_dir, do: %{config | gluetun_dir: state.gluetun_dir}, else: config
  end

  # With the VPN off a failed write changes nothing that runs, and installs
  # without /config (bare releases, the NixOS module) would log it on every
  # save.
  defp write_settings(config, env) do
    case SettingsFile.write(config, env) do
      {:ok, _hash} ->
        []

      {:error, reason} when config.enabled? ->
        Logger.error(Status.describe(reason))
        [reason]

      {:error, reason} ->
        Logger.debug(Status.describe(reason))
        []
    end
  end

  defp unchanged?(%{current: nil}, %Config{enabled?: true}), do: false

  defp unchanged?(%{current: nil} = state, %Config{enabled?: false}),
    do: DynamicSupervisor.which_children(state.instances) == []

  defp unchanged?(state, config) do
    Config.restart_key(state.current) == Config.restart_key(config) and
      DynamicSupervisor.which_children(state.instances) != []
  end

  defp restart(state, config, expected_hash) do
    stop_instances(state.instances)
    Mydia.Vpn.put_proxy_ready(false)

    if config.enabled?,
      do: start_instance(state, config, expected_hash),
      else: %{reset_failures(state) | current: nil}
  end

  defp start_instance(state, config, expected_hash) do
    tree_opts = [config: config, expected_hash: expected_hash]

    case DynamicSupervisor.start_child(state.instances, {Mydia.Vpn.Supervisor, tree_opts}) do
      {:ok, _pid} -> %{reset_failures(state) | current: config}
      {:error, reason} -> start_failed(%{state | current: nil}, config, reason)
    end
  end

  defp start_failed(state, config, reason) do
    key = Config.restart_key(config)
    failures = if state.failed_key == key, do: state.start_failures + 1, else: 1
    delay = retry_delay(state.retry_delays, failures)

    Logger.error("built-in VPN not started: #{inspect(reason)}; retrying in #{div(delay, 1000)}s")

    :persistent_term.put({__MODULE__, state.name}, %{
      config
      | warnings: config.warnings ++ [{:start_failed, reason}]
    })

    token = make_ref()
    Process.send_after(self(), {:retry_start, token}, delay)
    %{state | failed_key: key, start_failures: failures, retry: token}
  end

  defp reset_failures(state), do: %{state | failed_key: nil, start_failures: 0, retry: nil}

  defp retry_delay(delays, n), do: Enum.at(delays, n - 1, List.last(delays))

  defp stop_instances(instances) do
    for {_, pid, _, _} <- DynamicSupervisor.which_children(instances), is_pid(pid) do
      DynamicSupervisor.terminate_child(instances, pid)
    end

    :ok
  end

  defp monitor_instances(%{instances_ref: nil} = state) do
    case GenServer.whereis(state.instances) do
      pid when is_pid(pid) -> %{state | instances_ref: Process.monitor(pid)}
      _ -> state
    end
  end

  defp monitor_instances(state), do: state
end
