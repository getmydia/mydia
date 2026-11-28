defmodule Mydia.Downloads.BuiltIn.SupervisorTest do
  use ExUnit.Case, async: true

  alias Mydia.Downloads.BuiltIn.{Config, Engine, SpaceGuard, Status, VpnGate}
  alias Mydia.Downloads.BuiltIn.Supervisor, as: BuiltInSupervisor

  defp ids(children), do: Enum.map(children, &Supervisor.child_spec(&1, []).id)

  defp engine_spec(children) do
    Enum.find(children, &(Supervisor.child_spec(&1, []).id == Engine))
    |> Supervisor.child_spec([])
  end

  defp engine_opts(children) do
    {Engine, :start_link, [opts]} = engine_spec(children).start
    opts
  end

  test "disabled starts nothing" do
    assert BuiltInSupervisor.children(%Config{enabled?: false}, credentials: {"u", "p"}) == []
  end

  test "without a VPN the engine autostarts" do
    children = BuiltInSupervisor.children(%Config{enabled?: true}, credentials: {"u", "p"})
    assert ids(children) == [Status, Engine, SpaceGuard]
    assert engine_opts(children)[:autostart] == true
  end

  test "the space guard gets the config and the shared Status" do
    config = %Config{enabled?: true}
    children = BuiltInSupervisor.children(config, credentials: {"u", "p"})
    spec = Enum.find(children, &(Supervisor.child_spec(&1, []).id == SpaceGuard))
    {SpaceGuard, :start_link, [opts]} = Supervisor.child_spec(spec, []).start
    assert opts[:config] == config
    assert opts[:status] == Status
  end

  # The VPN runs in its own tree; the gate follows its status and starts the
  # engine, so a tunneled engine does not autostart.
  test "with torrents tunneled the gate is added and the engine does not autostart" do
    config = %Config{enabled?: true, tunnel?: true, vpn_interface: "tun0"}
    children = BuiltInSupervisor.children(config, credentials: {"u", "p"})

    assert ids(children) == [Status, Engine, VpnGate, SpaceGuard]
    assert engine_opts(children)[:autostart] == false

    spec = Enum.find(children, &(Supervisor.child_spec(&1, []).id == VpnGate))
    {VpnGate, :start_link, [opts]} = Supervisor.child_spec(spec, []).start
    assert opts[:config] == config
  end

  test "with torrents off the tunnel there is no gate and the engine autostarts" do
    children = BuiltInSupervisor.children(%Config{enabled?: true}, credentials: {"u", "p"})
    refute VpnGate in ids(children)
    assert engine_opts(children)[:autostart] == true
  end

  test "the engine's API port comes from the config" do
    children =
      BuiltInSupervisor.children(%Config{enabled?: true, api_port: 4036}, credentials: {"u", "p"})

    assert engine_opts(children)[:api_port] == 4036
  end

  test "the engine gets time to stop rqbit before it is killed" do
    children = BuiltInSupervisor.children(%Config{enabled?: true}, credentials: {"u", "p"})
    assert engine_spec(children).shutdown == 15_000
  end

  test "Status starts with the config's warnings" do
    children =
      BuiltInSupervisor.children(
        %Config{enabled?: true, warnings: [{:invalid_port, "x"}]},
        credentials: {"u", "p"}
      )

    spec = Enum.find(children, &(Supervisor.child_spec(&1, []).id == Status))
    {Status, :start_link, [opts]} = Supervisor.child_spec(spec, []).start
    assert opts[:warnings] == [{:invalid_port, "x"}]
  end

  test "start_link builds its children from :config and registers no name" do
    pid =
      start_supervised!(
        {BuiltInSupervisor, config: %Config{enabled?: false}, credentials: {"u", "p"}}
      )

    assert Supervisor.which_children(pid) == []
    refute Process.whereis(BuiltInSupervisor) == pid
  end
end
