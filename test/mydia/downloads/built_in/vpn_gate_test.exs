defmodule Mydia.Downloads.BuiltIn.VpnGateTest do
  use ExUnit.Case, async: true

  alias Mydia.Downloads.BuiltIn.{Config, VpnGate}
  alias Mydia.Vpn.Status

  @up {:up, %{provider: "mullvad", public_ip: "203.0.113.5", tunnel_ip: "10.2.0.2"}}

  setup do
    topic = "vpn:status:#{System.unique_integer([:positive])}"
    test_pid = self()

    %{
      topic: topic,
      engine_fun: fn message ->
        send(test_pid, {:engine, message})
        :ok
      end
    }
  end

  defp status(parts), do: struct!(Status, parts)
  defp ok_leak, do: %{torrent: :ok, proxy: :ok}

  defp start_gate(ctx, initial \\ nil, extra \\ []) do
    opts =
      Keyword.merge(
        [
          config: %Config{enabled?: true, tunnel?: true, vpn_interface: "tun0", port: 51413},
          engine_fun: ctx.engine_fun,
          status_fun: fn -> initial end,
          topic: ctx.topic,
          name: :"gate_#{System.unique_integer([:positive])}"
        ],
        extra
      )

    start_supervised!({VpnGate, opts})
  end

  defp broadcast(ctx, status),
    do: Phoenix.PubSub.broadcast(Mydia.PubSub, ctx.topic, {:vpn_status, status})

  test "no status at init stops the engine as connecting", ctx do
    start_gate(ctx)
    assert_receive {:engine, {:stop, :vpn_connecting}}, 1_000
  end

  test "a status read at init is applied", ctx do
    start_gate(
      ctx,
      status(vpn: @up, leak: ok_leak(), port: {:forwarded, 41_000, DateTime.utc_now()})
    )

    assert_receive {:engine, {:start, 41_000, "10.2.0.2", nil}}, 1_000
  end

  test "an up tunnel with a passed torrent leak check starts the engine on the forwarded port",
       ctx do
    start_gate(ctx)
    assert_receive {:engine, {:stop, :vpn_connecting}}, 1_000

    broadcast(
      ctx,
      status(vpn: @up, leak: ok_leak(), port: {:forwarded, 41_000, DateTime.utc_now()})
    )

    assert_receive {:engine, {:start, 41_000, "10.2.0.2", nil}}, 1_000
  end

  test "no forwarded port uses the configured port", ctx do
    start_gate(ctx)
    broadcast(ctx, status(vpn: @up, leak: ok_leak(), port: {:static, 51413}))
    assert_receive {:engine, {:start, 51413, "10.2.0.2", nil}}, 1_000
    broadcast(ctx, status(vpn: @up, leak: ok_leak(), port: nil))
    assert_receive {:engine, {:start, 51413, "10.2.0.2", nil}}, 1_000
  end

  test "a failed port forward keeps the last port", ctx do
    start_gate(ctx)
    port = {:failed, {:port_forward_failed, "x"}, 40_999}
    broadcast(ctx, status(vpn: @up, leak: ok_leak(), port: port))
    assert_receive {:engine, {:start, 40_999, "10.2.0.2", nil}}, 1_000
  end

  test "a down tunnel stops the engine with the reason", ctx do
    start_gate(ctx)
    broadcast(ctx, status(vpn: {:down, :vpn_down}))
    assert_receive {:engine, {:stop, :vpn_down}}, 1_000
  end

  test "a failed torrent leak check never starts the engine", ctx do
    start_gate(ctx)
    assert_receive {:engine, {:stop, :vpn_connecting}}, 1_000
    broadcast(ctx, status(vpn: @up, leak: %{torrent: {:error, :leak_detected}, proxy: :ok}))
    assert_receive {:engine, {:stop, :leak_detected}}, 1_000
    refute_received {:engine, {:start, _, _, _}}
  end

  test "a pending torrent leak check keeps the engine stopped as connecting", ctx do
    start_gate(ctx)
    broadcast(ctx, status(vpn: @up))
    assert_receive {:engine, {:stop, :vpn_connecting}}, 1_000
    assert_receive {:engine, {:stop, :vpn_connecting}}, 1_000
    refute_received {:engine, {:start, _, _, _}}
  end

  test "a proxy leak does not stop torrents", ctx do
    start_gate(ctx)
    broadcast(ctx, status(vpn: @up, leak: %{torrent: :ok, proxy: {:error, :proxy_leak_detected}}))
    assert_receive {:engine, {:start, 51413, "10.2.0.2", nil}}, 1_000
  end

  test "an up tunnel without a tunnel address stops the engine", ctx do
    start_gate(ctx)
    # The stop from init first, so the one below answers the broadcast.
    assert_receive {:engine, {:stop, :vpn_connecting}}, 1_000
    vpn = {:up, %{provider: "mullvad", public_ip: "203.0.113.5", tunnel_ip: ""}}
    broadcast(ctx, status(vpn: vpn, leak: ok_leak()))
    assert_receive {:engine, {:stop, :vpn_connecting}}, 1_000
    refute_received {:engine, {:start, _, _, _}}
  end

  test "engine calls repeat on every status and a changed tunnel address follows", ctx do
    start_gate(ctx)
    broadcast(ctx, status(vpn: @up, leak: ok_leak()))
    broadcast(ctx, status(vpn: @up, leak: ok_leak()))
    assert_receive {:engine, {:start, 51413, "10.2.0.2", nil}}, 1_000
    assert_receive {:engine, {:start, 51413, "10.2.0.2", nil}}, 1_000

    moved = {:up, %{provider: "mullvad", public_ip: "203.0.113.5", tunnel_ip: "10.2.0.9"}}
    broadcast(ctx, status(vpn: moved, leak: ok_leak()))
    assert_receive {:engine, {:start, 51413, "10.2.0.9", nil}}, 1_000
  end

  # A rebuilt namespace can come back with the same port and addresses; only
  # its identity tells the engine that rqbit is stranded in the old one.
  test "the namespace identity reaches the engine with the port and address", ctx do
    start_gate(ctx)
    {:up, up} = @up
    broadcast(ctx, status(vpn: {:up, Map.put(up, :netns, {0, 4, 1})}, leak: ok_leak()))
    assert_receive {:engine, {:start, 51413, "10.2.0.2", {0, 4, 1}}}, 1_000

    broadcast(ctx, status(vpn: {:up, Map.put(up, :netns, {0, 4, 2})}, leak: ok_leak()))
    assert_receive {:engine, {:start, 51413, "10.2.0.2", {0, 4, 2}}}, 1_000
  end

  test "an engine call that exits does not crash the gate", ctx do
    test_pid = self()

    engine_fun = fn message ->
      send(test_pid, {:engine, message})
      exit({:timeout, {GenServer, :call, [:engine, message, 20_000]}})
    end

    pid = start_gate(%{ctx | engine_fun: engine_fun})
    broadcast(ctx, status(vpn: @up, leak: ok_leak()))
    assert_receive {:engine, {:start, 51413, "10.2.0.2", nil}}, 1_000
    # The callback sends before it exits; a synchronous call returns only
    # once the gate has handled that exit.
    :sys.get_state(pid)
    assert Process.alive?(pid)
  end
end
