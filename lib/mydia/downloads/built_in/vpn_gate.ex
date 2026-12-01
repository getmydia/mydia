defmodule Mydia.Downloads.BuiltIn.VpnGate do
  @moduledoc """
  Gates the built-in engine on the VPN while torrents are tunneled.

  The VPN runs in its own tree and reports on `Mydia.Vpn.Status`. This process
  follows it: the engine starts only while the tunnel is up with a readable
  tunnel address and the torrent side of the leak check passed, listening on
  the tunnel address and the forwarded port. Any other state stops it with the
  status's reason.

  The current status is read once at init, since a broadcast before this
  process subscribed is otherwise lost, and every `{:vpn_status, _}` repeats
  the engine call. Engine calls are idempotent. It is started only when
  `Config.tunnel?`; torrents kept off the tunnel never see it.

  Options: `:config` (required), `:engine` (default `Engine`), `:engine_fun`,
  `:status_fun` (default `Mydia.Vpn.status/0`) and `:topic`.
  """

  use GenServer
  require Logger

  alias Mydia.Downloads.BuiltIn.Engine
  alias Mydia.Vpn.Status

  def start_link(opts),
    do: GenServer.start_link(__MODULE__, opts, name: Keyword.get(opts, :name, __MODULE__))

  def child_spec(opts),
    do: %{id: Keyword.get(opts, :name, __MODULE__), start: {__MODULE__, :start_link, [opts]}}

  @impl true
  def init(opts) do
    engine = Keyword.get(opts, :engine, Engine)

    state = %{
      config: Keyword.fetch!(opts, :config),
      engine_fun: Keyword.get(opts, :engine_fun, default_engine_fun(engine)),
      status_fun: Keyword.get(opts, :status_fun, &Mydia.Vpn.status/0)
    }

    Phoenix.PubSub.subscribe(Mydia.PubSub, Keyword.get(opts, :topic, Status.topic()))
    {:ok, state, {:continue, :initial}}
  end

  # Done after init: stopping rqbit can take longer than start_link waits. The
  # gate can restart without the engine restarting, so a fresh gate also stops
  # an ungated engine while the status is not known.
  @impl true
  def handle_continue(:initial, state) do
    case state.status_fun.() do
      nil -> call_engine(state, {:stop, :vpn_connecting})
      %Status{} = status -> apply_status(state, status)
    end

    {:noreply, state}
  end

  @impl true
  def handle_info({:vpn_status, %Status{} = status}, state) do
    apply_status(state, status)
    {:noreply, state}
  end

  def handle_info(_other, state), do: {:noreply, state}

  # The namespace identity rides along so a rebuilt namespace restarts rqbit
  # even when the port and tunnel address come back the same.
  defp apply_status(
         state,
         %Status{vpn: {:up, %{tunnel_ip: ip} = up}, leak: %{torrent: :ok}} = status
       )
       when is_binary(ip) and ip != "" do
    call_engine(state, {:start, listen_port(status.port, state.config), ip, Map.get(up, :netns)})
  end

  defp apply_status(state, status) do
    call_engine(state, {:stop, Status.torrent_blocking_reason(status) || :vpn_connecting})
  end

  defp listen_port({:forwarded, n, _since}, _config), do: n
  defp listen_port({:forwarded, n}, _config), do: n
  defp listen_port({:failed, _reason, last}, _config), do: last
  defp listen_port(_other, config), do: config.port

  # An engine that does not answer must not crash the gate: the next status
  # repeats the call, since engine calls are idempotent.
  defp call_engine(state, message) do
    case state.engine_fun.(message) do
      :ok -> :ok
      other -> Logger.warning("Engine #{inspect(message)} returned #{inspect(other)}")
    end
  catch
    :exit, reason ->
      Logger.error("Engine #{inspect(message)} failed: #{inspect(reason)}")
      :error
  end

  defp default_engine_fun(engine) do
    fn
      {:start, port, listen_ip, netns} -> Engine.start_engine(engine, port, listen_ip, netns)
      {:stop, reason} -> Engine.stop_engine(engine, reason)
    end
  end
end
