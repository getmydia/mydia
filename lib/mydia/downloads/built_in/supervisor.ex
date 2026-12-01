defmodule Mydia.Downloads.BuiltIn.Supervisor do
  @moduledoc """
  One running instance of the built-in torrent client: `Status`, `Engine`, the
  `VpnGate` (only when torrents are tunneled) and last the `SpaceGuard`. The
  VPN runs in its own tree (`Mydia.Vpn.Supervisor`); with torrents tunneled
  (`Config.tunnel?`) the engine does not start on its own and `VpnGate`
  starts it from the VPN's status.

  `Mydia.Downloads.BuiltIn.Manager` decides what runs and starts this tree
  under a `DynamicSupervisor`, replacing the whole tree whenever the effective
  config changes. The tree only builds its children from the options it is
  given; it reads no environment and stores nothing globally.

  `rest_for_one`: if `Status` restarts, the engine restarts with it, so
  nothing reports into a fresh, empty status.

  Options: `:config` (a `Config`, required), `:credentials` (required),
  `:api_port` (default `config.api_port`) and `:rqbit_path` (default
  `"rqbit"`).
  """

  use Supervisor

  alias Mydia.Downloads.BuiltIn.{Config, Engine, SpaceGuard, Status, VpnGate}

  # The engine's terminate waits up to 10s for rqbit to exit.
  @engine_shutdown_ms 15_000

  def start_link(opts), do: Supervisor.start_link(__MODULE__, opts)

  @impl true
  def init(opts) do
    opts |> Keyword.fetch!(:config) |> children(opts) |> Supervisor.init(strategy: :rest_for_one)
  end

  @spec children(Config.t(), keyword()) :: [Supervisor.child_spec() | {module(), keyword()}]
  def children(%Config{enabled?: false}, _opts), do: []

  def children(%Config{} = config, opts) do
    engine =
      Supervisor.child_spec(
        {Engine,
         config: config,
         credentials: Keyword.fetch!(opts, :credentials),
         api_port: Keyword.get(opts, :api_port, config.api_port),
         rqbit_path: Keyword.get(opts, :rqbit_path, "rqbit"),
         vpn_exec_path: Keyword.get(opts, :vpn_exec_path, "vpn-exec"),
         autostart: not config.tunnel?},
        shutdown: @engine_shutdown_ms
      )

    # The engine writes the default-named Status too. The gate sits after the
    # engine, so a restarted engine is gated again. The guard is last, so
    # under rest_for_one a guard crash restarts only the guard.
    [{Status, warnings: config.warnings}, engine] ++
      gate(config) ++ [{SpaceGuard, config: config, status: Status}]
  end

  defp gate(%Config{tunnel?: true} = config), do: [{VpnGate, config: config}]
  defp gate(%Config{}), do: []
end
