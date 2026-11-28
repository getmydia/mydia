defmodule Mydia.Test.FakeManager do
  @moduledoc """
  Publishes a fixed config where a manager's `current/0` reads it: the
  built-in client's (`Mydia.Downloads.BuiltIn.Manager`) for a
  `Mydia.Downloads.BuiltIn.Config`, the VPN's (`Mydia.Vpn.Manager`) for a
  `Mydia.Vpn.Config`, so a page reads the preflight file from a temp dir
  instead of /config/gluetun.
  """
  use GenServer

  def start_link(config),
    do: GenServer.start_link(__MODULE__, config, name: manager(config))

  def child_spec(config),
    do: %{id: {__MODULE__, manager(config)}, start: {__MODULE__, :start_link, [config]}}

  defp manager(%Mydia.Vpn.Config{}), do: Mydia.Vpn.Manager
  defp manager(_built_in), do: Mydia.Downloads.BuiltIn.Manager

  @impl true
  def init(config) do
    # So terminate/2 runs on the test supervisor's shutdown and the next
    # test does not read this config.
    Process.flag(:trap_exit, true)
    :persistent_term.put({manager(config), manager(config)}, config)
    {:ok, config}
  end

  @impl true
  def terminate(_reason, config),
    do: :persistent_term.erase({manager(config), manager(config)})

  @impl true
  def handle_call(:current, _from, config), do: {:reply, config, config}
end
