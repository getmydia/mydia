defmodule Mydia.Vpn.Supervisor do
  @moduledoc """
  One running instance of the built-in VPN: `Mydia.Vpn.Status`, then the
  `Mydia.Vpn.Gate` that writes it.

  `Mydia.Vpn.Manager` starts this tree under the `Mydia.Vpn.Instances`
  `DynamicSupervisor` while the VPN is enabled, and replaces the whole tree
  whenever the VPN's config changes, so a new setting always waits for the root
  loop to apply it. The tree builds its children from the options it is given;
  it reads no environment.

  `rest_for_one`: if `Status` restarts, the gate restarts with it, so nothing
  reports into a fresh, empty status.

  Options: `:config` (a `Mydia.Vpn.Config`, required) and `:expected_hash`
  (the settings file hash the gate waits for).
  """

  use Supervisor

  alias Mydia.Vpn.{Config, Gate, Status}

  def start_link(opts), do: Supervisor.start_link(__MODULE__, opts)

  @impl true
  def init(opts) do
    opts |> Keyword.fetch!(:config) |> children(opts) |> Supervisor.init(strategy: :rest_for_one)
  end

  @spec children(Config.t(), keyword()) :: [{module(), keyword()}]
  def children(%Config{enabled?: false}, _opts), do: []

  def children(%Config{} = config, opts) do
    [
      {Status, warnings: config.warnings},
      {Gate, config: config, expected_hash: Keyword.get(opts, :expected_hash)}
    ]
  end
end
