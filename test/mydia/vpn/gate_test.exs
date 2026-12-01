defmodule Mydia.Vpn.GateTest do
  use ExUnit.Case, async: true

  import ExUnit.CaptureLog

  alias Mydia.Vpn.{Config, Gate, Status}

  @moduletag :tmp_dir
  # Every transition into a down state logs an error.
  @moduletag :capture_log

  setup %{tmp_dir: dir} do
    bypass = Bypass.open()
    status = :"status_#{System.unique_integer([:positive])}"
    topic = "vpn:status:test:#{System.unique_integer([:positive])}"
    start_supervised!({Status, name: status, topic: topic})
    Phoenix.PubSub.subscribe(Mydia.PubSub, topic)
    File.write!(Path.join(dir, "apikey"), "k3y")
    File.write!(Path.join(dir, "proxyauth"), "mydia:pr0xy\n")
    File.write!(Path.join(dir, "preflight"), "net_admin=ok\ntun=ok\n")

    config = %Config{enabled?: true, provider: "protonvpn", port: 51413, gluetun_dir: dir}
    # Each gate writes its own readiness and proxy-headers keys, so async
    # tests never share one.
    ready_key = {__MODULE__, System.unique_integer([:positive])}
    headers_key = {__MODULE__, :headers, System.unique_integer([:positive])}

    %{
      bypass: bypass,
      status: status,
      config: config,
      dir: dir,
      ready_key: ready_key,
      headers_key: headers_key
    }
  end

  defp start_vpn(ctx, leak_result) when not is_function(leak_result),
    do: start_vpn(ctx, fn _public_ip -> leak_result end)

  defp start_vpn(ctx, leak_fun) when is_function(leak_fun, 0),
    do: start_vpn(ctx, fn _public_ip -> leak_fun.() end)

  defp start_vpn(ctx, leak_fun) do
    test_pid = self()

    # What torrents may do after each poll; the built-in engine's gate acts on
    # the same verdict through `Mydia.Vpn.Status`.
    verdict_fun = fn
      {:ready, port, listen_ip} ->
        send(test_pid, {:torrents_ready, port})
        send(test_pid, {:torrents_listen, port, listen_ip})

      {:blocked, reason} ->
        send(test_pid, {:torrents_blocked, reason})
    end

    # `:gate_default` leaves the gate's own tunnel address reader in place.
    tunnel_ip =
      case Map.get(ctx, :tunnel_ip_fun, fn _interface -> {:ok, "10.2.0.2"} end) do
        :gate_default -> []
        fun -> [tunnel_ip_fun: fun]
      end

    start_supervised!(
      {Gate,
       [
         name: :"vpn_#{System.unique_integer([:positive])}",
         config: ctx.config,
         status: ctx.status,
         ready_key: ctx.ready_key,
         headers_key: ctx.headers_key,
         verdict_fun: verdict_fun,
         reverify_ms: Map.get(ctx, :reverify_ms, 60_000),
         netns_fun: Map.get(ctx, :netns_fun, fn -> {:ok, {0, 4, 1}} end),
         base_url: "http://localhost:#{ctx.bypass.port}",
         interval_ms: 50,
         leak_check: fn public_ip -> torrent_side(leak_fun.(public_ip)) end
       ]
       |> Keyword.merge(tunnel_ip)
       |> Keyword.merge(Map.get(ctx, :vpn_opts, []))}
    )
  end

  # A bare result is the torrent side's, with the proxy side passing; a map
  # is both sides as `LeakCheck.run/1` returns them.
  defp torrent_side(%{} = sides), do: sides
  defp torrent_side(result), do: %{torrent: result, proxy: :ok}

  defp gluetun(bypass, status, port) do
    Bypass.stub(bypass, "GET", "/v1/vpn/status", fn conn ->
      Plug.Conn.resp(conn, 200, Jason.encode!(%{status: status}))
    end)

    Bypass.stub(bypass, "GET", "/v1/publicip/ip", fn conn ->
      Plug.Conn.resp(conn, 200, ~s({"public_ip":"203.0.113.9"}))
    end)

    Bypass.stub(bypass, "GET", "/v1/portforward", fn conn ->
      Plug.Conn.resp(conn, 200, Jason.encode!(%{port: port}))
    end)
  end

  test "running VPN with a passed leak check clears torrents on the forwarded port", ctx do
    gluetun(ctx.bypass, "running", 40_123)
    start_vpn(ctx, :ok)

    assert_receive {:torrents_ready, 40_123}, 1_000

    assert %Status{vpn: {:up, %{provider: "protonvpn", public_ip: "203.0.113.9"}}} =
             Status.get(ctx.status)

    assert %Status{port: {:forwarded, 40_123, _}} = Status.get(ctx.status)
  end

  test "no forwarded port uses the configured port", ctx do
    gluetun(ctx.bypass, "running", 0)
    start_vpn(ctx, :ok)
    assert_receive {:torrents_ready, 51413}, 1_000
  end

  test "a failed leak check never clears torrents", ctx do
    gluetun(ctx.bypass, "running", 0)
    start_vpn(ctx, {:error, :leak_detected})

    assert_receive {:torrents_blocked, :leak_detected}, 1_000
    refute_received {:torrents_ready, _}

    assert %Status{vpn: {:up, _}, leak: %{torrent: {:error, :leak_detected}}} =
             Status.get(ctx.status)
  end

  test "a stopped VPN blocks torrents and shows the last log line", ctx do
    File.write!(Path.join(ctx.dir, "gluetun.log"), "INFO ok\nERROR [vpn] auth failed\n")
    gluetun(ctx.bypass, "stopped", 0)
    start_vpn(ctx, :ok)

    assert_receive {:torrents_blocked, {:vpn_down, "ERROR [vpn] auth failed"}}, 1_000
  end

  test "a failing OpenVPN handshake is shown, though gluetun logs it as a warning", ctx do
    File.write!(
      Path.join(ctx.dir, "gluetun.log"),
      "2026-11-27T19:46:55-05:00 WARN [openvpn] TLS Error: TLS key negotiation failed to occur within 60 seconds (check your network connectivity)\n" <>
        "2026-11-27T19:46:55-05:00 INFO [vpn] retrying in 15s\n"
    )

    gluetun(ctx.bypass, "stopped", 0)
    start_vpn(ctx, :ok)

    assert_receive {:torrents_blocked,
                    {:vpn_down,
                     "WARN [openvpn] TLS Error: TLS key negotiation failed to occur within 60 seconds (check your network connectivity)"}},
                   1_000
  end

  test "a preflight problem is reported without calling gluetun", ctx do
    File.write!(Path.join(ctx.dir, "preflight"), "net_admin=missing\ntun=ok\n")
    start_vpn(ctx, :ok)

    assert_receive {:torrents_blocked, :missing_net_admin}, 1_000
    assert %Status{vpn: {:down, :missing_net_admin}} = Status.get(ctx.status)
  end

  test "a missing SYS_ADMIN is reported without calling gluetun", ctx do
    File.write!(Path.join(ctx.dir, "preflight"), "net_admin=ok\ntun=ok\nsys_admin=missing\n")
    start_vpn(ctx, :ok)

    assert_receive {:torrents_blocked, :missing_sys_admin}, 1_000
    assert %Status{vpn: {:down, :missing_sys_admin}} = Status.get(ctx.status)
  end

  test "an unreadable preflight file is reported as such, not as unreachable", ctx do
    File.rm!(Path.join(ctx.dir, "preflight"))
    File.mkdir!(Path.join(ctx.dir, "preflight"))
    gluetun(ctx.bypass, "running", 0)
    start_vpn(ctx, :ok)

    assert_receive {:torrents_blocked, {:preflight_unreadable, :eisdir}}, 1_000
    assert %Status{vpn: {:down, {:preflight_unreadable, :eisdir}}} = Status.get(ctx.status)
  end

  test "an unreachable gluetun is reported", ctx do
    Bypass.down(ctx.bypass)
    start_vpn(ctx, :ok)
    assert_receive {:torrents_blocked, :vpn_unreachable}, 1_000
  end

  test "a steady running VPN does not re-broadcast the same status on every poll", ctx do
    gluetun(ctx.bypass, "running", 40_123)
    start_vpn(ctx, :ok)

    # Several polls: the engine is called each time, Status is written once.
    assert_receive {:torrents_ready, 40_123}, 1_000
    assert_receive {:torrents_ready, 40_123}, 1_000
    assert_receive {:torrents_ready, 40_123}, 1_000

    {:forwarded, 40_123, since} = Status.get(ctx.status).port

    broadcasts = drain_broadcasts([])
    up_broadcasts = Enum.filter(broadcasts, &match?(%Status{vpn: {:up, _}}, &1))
    assert [%Status{} | _] = up_broadcasts

    # :connecting, then :up, then :forwarded port: three puts in total.
    assert length(broadcasts) == 3
    assert {:forwarded, 40_123, ^since} = Status.get(ctx.status).port
  end

  # State shared with the Gate poll. Supervised, and started before Gate, so
  # ExUnit stops Gate first (reverse start order): a poll still in flight at
  # teardown never finds the state process gone.
  defp start_state(initial) do
    start_supervised!(%{
      id: {:state, System.unique_integer([:positive])},
      start: {Agent, :start_link, [fn -> initial end]}
    })
  end

  # Gluetun whose answers the test changes while the gate is polling.
  defp mutable_gluetun(bypass, initial) do
    agent = start_state(initial)

    Bypass.stub(bypass, "GET", "/v1/vpn/status", fn conn ->
      gluetun_resp(conn, agent, &%{status: &1.status})
    end)

    Bypass.stub(bypass, "GET", "/v1/publicip/ip", fn conn ->
      gluetun_resp(conn, agent, &%{public_ip: &1.ip})
    end)

    # `port: :error` makes the port forward read fail.
    Bypass.stub(bypass, "GET", "/v1/portforward", fn conn ->
      gluetun_resp(conn, agent, fn
        %{port: :error} -> :error
        %{port: port} -> %{port: port}
      end)
    end)

    agent
  end

  # The gate polls every 50ms, so a request can still be in flight at teardown,
  # after the state Agent is gone. Bypass fails the test on any error raised in
  # a stub, so that read answers 503 instead of exiting.
  defp gluetun_resp(conn, agent, fun) do
    case Agent.get(agent, fun) do
      :error -> Plug.Conn.resp(conn, 500, "")
      body -> Plug.Conn.resp(conn, 200, Jason.encode!(body))
    end
  catch
    :exit, _ -> Plug.Conn.resp(conn, 503, "")
  end

  defp counting_leak_check(results) do
    test_pid = self()
    counter = start_state(0)

    fn ->
      n = Agent.get_and_update(counter, &{&1 + 1, &1 + 1})
      send(test_pid, {:leak_check, n})
      results.(n)
    end
  end

  # The reason matches the VPN's :connecting, so the panel does not say the
  # tunnel is down while it says it is connecting.
  test "a fresh gate blocks torrents as connecting", ctx do
    gluetun(ctx.bypass, "stopped", 0)
    start_vpn(ctx, :ok)
    assert_receive {:torrents_blocked, :vpn_connecting}, 1_000
  end

  describe "proxy readiness" do
    test "is true while running with the proxy side passed, false once stopped", ctx do
      agent = mutable_gluetun(ctx.bypass, %{status: "running", ip: "203.0.113.1", port: 0})
      refute Mydia.Vpn.proxy_ready?(ctx.ready_key)

      start_vpn(ctx, %{torrent: :skipped, proxy: :ok})

      assert_receive {:vpn_status, %Status{vpn: {:up, _}, leak: %{proxy: :ok}}}, 1_000
      assert Mydia.Vpn.proxy_ready?(ctx.ready_key)

      Agent.update(agent, &%{&1 | status: "stopped"})
      assert_receive {:vpn_status, %Status{vpn: {:down, :vpn_down}}}, 1_000
      refute Mydia.Vpn.proxy_ready?(ctx.ready_key)
    end

    test "stays false while the proxy side fails, whatever the torrent side", ctx do
      gluetun(ctx.bypass, "running", 0)
      start_vpn(ctx, %{torrent: :ok, proxy: {:error, :proxy_leak_detected}})

      assert_receive {:vpn_status,
                      %Status{vpn: {:up, _}, leak: %{proxy: {:error, :proxy_leak_detected}}}},
                     1_000

      assert_receive {:torrents_ready, 51413}, 1_000
      refute Mydia.Vpn.proxy_ready?(ctx.ready_key)
    end

    test "a proxy side verified without Mydia's own answer is ready, with a warning", ctx do
      gluetun(ctx.bypass, "running", 0)

      log =
        ExUnit.CaptureLog.capture_log(fn ->
          start_vpn(ctx, %{torrent: :skipped, proxy: {:ok, :direct_unreachable}})

          assert_receive {:vpn_status,
                          %Status{vpn: {:up, _}, leak: %{proxy: {:ok, :direct_unreachable}}}},
                         1_000

          assert_receive {:torrents_ready, nil}, 1_000
        end)

      assert Mydia.Vpn.proxy_ready?(ctx.ready_key)

      assert log =~
               "direct request to the relay failed; proxy verified against the VPN's public address only"
    end

    test "a failed torrent side leaves the proxy ready", ctx do
      gluetun(ctx.bypass, "running", 0)
      start_vpn(ctx, %{torrent: {:error, :leak_detected}, proxy: :ok})

      assert_receive {:torrents_blocked, :leak_detected}, 1_000
      assert Mydia.Vpn.proxy_ready?(ctx.ready_key)
    end

    test "is cleared when the gate stops", ctx do
      gluetun(ctx.bypass, "running", 0)
      pid = start_vpn(ctx, %{torrent: :skipped, proxy: :ok})
      assert_receive {:vpn_status, %Status{leak: %{proxy: :ok}}}, 1_000
      assert Mydia.Vpn.proxy_ready?(ctx.ready_key)

      # Through the test supervisor: a plain stop is a normal exit, which
      # restarts this permanent child, and the new gate could mark the proxy
      # ready again before the check below. The child id is its name.
      {:registered_name, name} = Process.info(pid, :registered_name)
      stop_supervised!(name)
      refute Mydia.Vpn.proxy_ready?(ctx.ready_key)
    end

    test "carries the tunnel address on the up status", ctx do
      gluetun(ctx.bypass, "running", 0)
      start_vpn(ctx, :ok)

      assert_receive {:vpn_status,
                      %Status{
                        vpn:
                          {:up,
                           %{
                             provider: "protonvpn",
                             public_ip: "203.0.113.9",
                             tunnel_ip: "10.2.0.2"
                           }}
                      }},
                     1_000
    end
  end

  test "with torrents not tunneled, no port is chosen", ctx do
    gluetun(ctx.bypass, "running", 40_123)
    ctx = %{ctx | config: %{ctx.config | tunnel_torrents?: false}}
    start_vpn(ctx, %{torrent: :skipped, proxy: :ok})

    assert_receive {:torrents_ready, nil}, 1_000
    assert %Status{port: nil, vpn: {:up, _}} = Status.get(ctx.status)
  end

  test "a passed leak check is not repeated while it is fresh", ctx do
    gluetun(ctx.bypass, "running", 0)
    start_vpn(ctx, counting_leak_check(fn _ -> :ok end))

    assert_receive {:leak_check, 1}, 1_000
    for _ <- 1..3, do: assert_receive({:torrents_ready, 51413}, 1_000)
    refute_received {:leak_check, 2}
  end

  # A gluetun restart between polls can land on the same addresses.
  test "a passed leak check expires and is run again on unchanged addresses", ctx do
    gluetun(ctx.bypass, "running", 0)
    ctx = Map.put(ctx, :reverify_ms, 0)
    start_vpn(ctx, counting_leak_check(fn _ -> :ok end))

    assert_receive {:leak_check, 1}, 1_000
    assert_receive {:leak_check, 2}, 1_000
  end

  test "a changed tunnel address re-runs the leak check", ctx do
    gluetun(ctx.bypass, "running", 0)
    agent = start_state("10.2.0.2")
    ctx = Map.put(ctx, :tunnel_ip_fun, fn _interface -> {:ok, Agent.get(agent, & &1)} end)
    start_vpn(ctx, counting_leak_check(fn _ -> :ok end))

    assert_receive {:leak_check, 1}, 1_000
    assert_receive {:torrents_listen, 51413, "10.2.0.2"}, 1_000
    Agent.update(agent, fn _ -> "10.2.0.9" end)
    assert_receive {:leak_check, 2}, 1_000
    assert_receive {:torrents_listen, 51413, "10.2.0.9"}, 1_000
  end

  # The root loop rebuilt the namespace (a holder died) and gluetun came back
  # on the same addresses and port before the next poll. rqbit is stranded in
  # the old namespace, so torrents reconnect: one connecting poll, a fresh
  # leak check, and the new identity on the status for the engine.
  @tag :capture_log
  test "a rebuilt namespace reconnects torrents and re-runs the leak check", ctx do
    gluetun(ctx.bypass, "running", 0)
    agent = start_state({0, 4, 1})
    ctx = Map.put(ctx, :netns_fun, fn -> {:ok, Agent.get(agent, & &1)} end)
    start_vpn(ctx, counting_leak_check(fn _ -> :ok end))

    assert_receive {:leak_check, 1}, 1_000
    assert_receive {:torrents_listen, 51413, "10.2.0.2"}, 1_000
    # The startup verdict, so the one asserted below is the rebuild's.
    assert_received {:torrents_blocked, :vpn_connecting}
    assert %Status{vpn: {:up, %{netns: {0, 4, 1}}}} = Status.get(ctx.status)

    Agent.update(agent, fn _ -> {0, 4, 2} end)
    assert_receive {:torrents_blocked, :vpn_connecting}, 1_000
    assert_receive {:leak_check, 2}, 1_000
    assert_receive {:torrents_listen, 51413, "10.2.0.2"}, 1_000
    assert %Status{vpn: {:up, %{netns: {0, 4, 2}}}} = Status.get(ctx.status)
  end

  # A rebuild between the poll's first identity read and its address reads
  # must not publish the old identity with the cached leak result: the two
  # reads disagree, the poll counts as connecting, and the next pass runs a
  # fresh leak check before torrents listen again.
  @tag :capture_log
  test "an identity that changes between reads publishes no cached pass", ctx do
    gluetun(ctx.bypass, "running", 0)
    # {reads still to answer with the old identity, the identity after them}
    agent = start_state({[], {0, 4, 1}})

    netns_fun = fn ->
      Agent.get_and_update(agent, fn
        {[next | rest], current} -> {{:ok, next}, {rest, current}}
        {[], current} = state -> {{:ok, current}, state}
      end)
    end

    # Polls only when the test sends one, so each step is one poll.
    ctx =
      ctx
      |> Map.put(:netns_fun, netns_fun)
      |> Map.put(:vpn_opts, interval_ms: 60_000)

    pid = start_vpn(ctx, counting_leak_check(fn _ -> :ok end))

    assert_receive {:leak_check, 1}, 1_000
    assert_receive {:torrents_listen, 51413, "10.2.0.2"}, 1_000
    flush_verdicts()

    # This poll's first read still sees the old namespace, its second read
    # the new one: connecting, with no cached pass in between.
    Agent.update(agent, fn _ -> {[{0, 4, 1}], {0, 4, 2}} end)
    send(pid, :poll)
    assert next_verdict() == {:torrents_blocked, :vpn_connecting}
    refute match?(%Status{vpn: {:up, _}}, Status.get(ctx.status))

    # The next poll sees the new namespace on both reads, after the one
    # that recorded the move, and checks again before torrents listen.
    send(pid, :poll)
    send(pid, :poll)
    assert_receive {:leak_check, 2}, 1_000
    assert_receive {:torrents_listen, 51413, "10.2.0.2"}, 1_000
    assert %Status{vpn: {:up, %{netns: {0, 4, 2}}}} = Status.get(ctx.status)
  end

  defp flush_verdicts do
    receive do
      {tag, _} when tag in [:torrents_ready, :torrents_blocked] -> flush_verdicts()
      {:torrents_listen, _, _} -> flush_verdicts()
    after
      0 -> :ok
    end
  end

  # The first verdict a poll sends: listening, or blocked.
  defp next_verdict do
    receive do
      {:torrents_listen, _, _} = listen -> listen
      {:torrents_blocked, _} = blocked -> blocked
    after
      1_000 -> flunk("no verdict from the poll")
    end
  end

  test "an unreadable namespace keeps the tunnel connecting", ctx do
    gluetun(ctx.bypass, "running", 0)
    ctx = Map.put(ctx, :netns_fun, fn -> :error end)
    start_vpn(ctx, :ok)

    assert_receive {:torrents_blocked, :vpn_connecting}, 1_000
    refute_received {:torrents_ready, _}
  end

  test "read_netns identifies what the link points at, and fails on a missing link", ctx do
    target = Path.join(ctx.dir, "ns-target")
    File.write!(target, "")
    link = Path.join(ctx.dir, "ns-link")
    File.ln_s!(target, link)

    %File.Stat{inode: inode} = File.stat!(target)
    assert {:ok, {_major, _minor, ^inode}} = Gate.read_netns(link)
    assert Gate.read_netns(Path.join(ctx.dir, "absent")) == :error
  end

  # A tunneled rqbit cannot listen below 1024; such a forward is a failed
  # one, and the engine keeps the static port.
  @tag :capture_log
  test "a forwarded port below 1024 is never handed to the engine", ctx do
    gluetun(ctx.bypass, "running", 443)
    start_vpn(ctx, :ok)

    assert_receive {:torrents_listen, 51413, "10.2.0.2"}, 1_000
    refute_received {:torrents_listen, 443, _}

    assert {:failed, {:port_forward_failed, message}, 51413} = Status.get(ctx.status).port
    assert message =~ "port 443, below 1024"
  end

  @tag :capture_log
  test "a leak check that raises blocks torrents and the gate survives", ctx do
    gluetun(ctx.bypass, "running", 0)
    pid = start_vpn(ctx, fn -> raise "boom" end)

    assert_receive {:torrents_blocked, {:leak_check_failed, "boom"}}, 1_000
    refute_received {:torrents_ready, _}
    Process.sleep(150)
    assert Process.alive?(pid)
    assert %Status{vpn: {:down, {:leak_check_failed, "boom"}}} = Status.get(ctx.status)
  end

  test "a changed public address re-runs the leak check before torrents continue", ctx do
    agent = mutable_gluetun(ctx.bypass, %{status: "running", ip: "203.0.113.1", port: 0})

    start_vpn(
      ctx,
      counting_leak_check(fn
        1 -> :ok
        _ -> {:error, :leak_detected}
      end)
    )

    assert_receive {:leak_check, 1}, 1_000
    assert_receive {:torrents_ready, 51413}, 1_000

    Agent.update(agent, &%{&1 | ip: "203.0.113.2"})

    assert_receive {:leak_check, 2}, 1_000
    assert_receive {:torrents_blocked, :leak_detected}, 1_000

    assert %Status{vpn: {:up, _}, leak: %{torrent: {:error, :leak_detected}}} =
             Status.get(ctx.status)
  end

  test "the control server defaults to the configured control port", ctx do
    config = %{ctx.config | control_port: 50_000}

    pid =
      start_supervised!(
        {Gate,
         name: :"vpn_#{System.unique_integer([:positive])}",
         config: config,
         status: ctx.status,
         ready_key: ctx.ready_key,
         interval_ms: 60_000}
      )

    assert :sys.get_state(pid).base_url == "http://127.0.0.1:50000"
    assert %Mydia.Vpn.Config{} = ctx.config
    assert Mydia.Vpn.Config.control_url(%Mydia.Vpn.Config{}) == "http://127.0.0.1:47800"
  end

  describe "a reverify that cannot reach the relay" do
    @unreachable {:error, {:leak_check_unreachable, "socket closed"}}

    setup ctx do
      gluetun(ctx.bypass, "running", 0)
      Map.put(ctx, :reverify_ms, 0)
    end

    test "keeps torrents running below the limit and recovers on the next pass", ctx do
      start_vpn(
        ctx,
        counting_leak_check(fn
          n when n in [2, 3] -> @unreachable
          _ -> :ok
        end)
      )

      assert_receive {:leak_check, 5}, 1_000
      refute_received {:torrents_blocked, {:leak_check_unreachable, _}}
      assert %Status{vpn: {:up, _}} = Status.get(ctx.status)
    end

    test "blocks torrents on the third in a row", ctx do
      test_pid = self()

      start_vpn(
        ctx,
        counting_leak_check(fn
          1 ->
            :ok

          4 ->
            # Hold check 4 until the test has looked: the gate is one process,
            # so everything the polls of checks 2 and 3 sent is in the mailbox
            # and nothing from check 4 can arrive yet.
            send(test_pid, {:check_4_waiting, self()})

            receive do
              :go -> @unreachable
            end

          _ ->
            @unreachable
        end)
      )

      assert_receive {:check_4_waiting, gate}, 1_000
      refute_received {:torrents_blocked, {:leak_check_unreachable, _}}
      send(gate, :go)

      assert_receive {:torrents_blocked, {:leak_check_unreachable, "socket closed"}}, 1_000

      assert %Status{vpn: {:up, _}, leak: %{torrent: {:error, {:leak_check_unreachable, _}}}} =
               Status.get(ctx.status)
    end

    test "is not tolerated on the first check", ctx do
      start_vpn(ctx, counting_leak_check(fn _ -> @unreachable end))

      assert_receive {:leak_check, 1}, 1_000
      assert_receive {:torrents_blocked, {:leak_check_unreachable, _}}, 1_000
      refute_received {:torrents_ready, _}
    end

    test "is not tolerated once the tunnel address changed", ctx do
      agent = start_state("10.2.0.2")
      ctx = Map.put(ctx, :tunnel_ip_fun, fn _interface -> {:ok, Agent.get(agent, & &1)} end)

      start_vpn(
        ctx,
        counting_leak_check(fn
          1 ->
            Agent.update(agent, fn _ -> "10.2.0.9" end)
            :ok

          _ ->
            @unreachable
        end)
      )

      assert_receive {:leak_check, 2}, 1_000
      assert_receive {:torrents_blocked, {:leak_check_unreachable, _}}, 1_000
    end

    test "does not soften a leak found on reverify", ctx do
      start_vpn(
        ctx,
        counting_leak_check(fn
          1 -> :ok
          2 -> @unreachable
          _ -> {:error, :leak_detected}
        end)
      )

      assert_receive {:leak_check, 3}, 1_000
      assert_receive {:torrents_blocked, :leak_detected}, 1_000
      refute_received {:torrents_blocked, {:leak_check_unreachable, _}}
    end
  end

  test "an unreadable public address blocks torrents without a leak check", ctx do
    Bypass.stub(ctx.bypass, "GET", "/v1/vpn/status", fn conn ->
      Plug.Conn.resp(conn, 200, ~s({"status":"running"}))
    end)

    Bypass.stub(ctx.bypass, "GET", "/v1/publicip/ip", fn conn ->
      Plug.Conn.resp(conn, 500, "")
    end)

    start_vpn(ctx, counting_leak_check(fn _ -> :ok end))

    assert_receive {:torrents_blocked, :vpn_connecting}, 1_000
    Process.sleep(150)
    refute_received {:torrents_ready, _}
    refute_received {:leak_check, _}
    assert %Status{vpn: :connecting} = Status.get(ctx.status)
  end

  test "torrents are cleared on the tunnel address", ctx do
    gluetun(ctx.bypass, "running", 40_123)
    start_vpn(ctx, :ok)
    assert_receive {:torrents_listen, 40_123, "10.2.0.2"}, 1_000
  end

  test "an unreadable tunnel address blocks torrents and leaves the VPN connecting", ctx do
    gluetun(ctx.bypass, "running", 40_123)
    ctx = Map.put(ctx, :tunnel_ip_fun, fn _interface -> {:error, :no_tunnel_address} end)
    start_vpn(ctx, counting_leak_check(fn _ -> :ok end))

    assert_receive {:torrents_blocked, :vpn_connecting}, 1_000
    refute_received {:leak_check, _}
    Process.sleep(150)
    refute_received {:torrents_ready, _}
    assert %Status{vpn: :connecting} = Status.get(ctx.status)
  end

  test "a changed tunnel address reclears torrents on the new one", ctx do
    gluetun(ctx.bypass, "running", 40_123)
    agent = start_state("10.2.0.2")
    ctx = Map.put(ctx, :tunnel_ip_fun, fn _interface -> {:ok, Agent.get(agent, & &1)} end)
    start_vpn(ctx, :ok)

    assert_receive {:torrents_listen, 40_123, "10.2.0.2"}, 1_000
    Agent.update(agent, fn _ -> "10.2.0.9" end)
    assert_receive {:torrents_listen, 40_123, "10.2.0.9"}, 1_000
  end

  # The tunnel exists only in the VPN's namespace, so the BEAM's own `ip`
  # would never see it.
  test "the tunnel address is read through vpn-exec, in the VPN's namespace", %{dir: dir} do
    assert Gate.tunnel_ip_command("tun0", "vpn-exec") ==
             {"vpn-exec", ["ip", "-4", "-o", "addr", "show", "dev", "tun0"]}

    stub = Path.join(dir, "vpn-exec")

    File.write!(stub, """
    #!/bin/sh
    [ "$*" = "ip -4 -o addr show dev wg0" ] || exit 2
    echo "7: wg0    inet 10.64.1.2/32 scope global wg0\\\\       valid_lft forever"
    """)

    File.chmod!(stub, 0o755)

    assert Gate.read_tunnel_ip("wg0", stub) == {:ok, "10.64.1.2"}
    assert {:error, {:exit, 2, _}} = Gate.read_tunnel_ip("tun0", stub)
  end

  test "the gate reads the tunnel address with the vpn-exec it is given", ctx do
    stub = Path.join(ctx.dir, "vpn-exec")

    File.write!(stub, """
    #!/bin/sh
    [ "$1 $6 $7" = "ip dev tun0" ] && echo "7: tun0    inet 10.2.0.7/32 scope global tun0"
    """)

    File.chmod!(stub, 0o755)
    gluetun(ctx.bypass, "running", 40_123)

    ctx
    |> Map.put(:tunnel_ip_fun, :gate_default)
    |> Map.put(:vpn_opts, vpn_exec: stub)
    |> Map.put(:config, %{ctx.config | interface: "tun0"})
    |> start_vpn(:ok)

    assert_receive {:torrents_listen, 40_123, "10.2.0.7"}, 1_000
  end

  test "missing proxy credentials keep the VPN down and the proxy unready", ctx do
    File.rm!(Path.join(ctx.dir, "proxyauth"))
    gluetun(ctx.bypass, "running", 0)
    start_vpn(ctx, :ok)

    assert_receive {:torrents_blocked, :vpn_unreachable}, 1_000
    refute Mydia.Vpn.proxy_ready?(ctx.ready_key)
    assert Mydia.Vpn.proxy_headers(ctx.headers_key) == []
  end

  test "the proxy credentials are published before the proxy is ready", ctx do
    gluetun(ctx.bypass, "running", 0)
    start_vpn(ctx, :ok)

    assert_receive {:torrents_ready, _}, 1_000
    assert Mydia.Vpn.proxy_ready?(ctx.ready_key)

    assert Mydia.Vpn.proxy_headers(ctx.headers_key) ==
             [{"proxy-authorization", "Basic " <> Base.encode64("mydia:pr0xy")}]
  end

  test "the tunnel address is parsed from ip output" do
    line = "7: tun0    inet 10.2.0.2/32 scope global tun0\\       valid_lft forever\\n"
    assert {:ok, "10.2.0.2"} = Gate.parse_tunnel_ip(line)
    assert {:error, _} = Gate.parse_tunnel_ip("")
    assert {:error, _} = Gate.parse_tunnel_ip("7: tun0    inet 999.1.1.1/32 scope global tun0\n")
  end

  test "up then stopped blocks torrents, and running again re-runs the leak check", ctx do
    agent = mutable_gluetun(ctx.bypass, %{status: "running", ip: "203.0.113.1", port: 0})
    start_vpn(ctx, counting_leak_check(fn _ -> :ok end))

    assert_receive {:leak_check, 1}, 1_000
    assert_receive {:torrents_ready, 51413}, 1_000
    flush_verdicts()

    Agent.update(agent, &%{&1 | status: "stopped"})
    assert_receive {:torrents_blocked, :vpn_down}, 1_000
    assert %Status{vpn: {:down, :vpn_down}} = Status.get(ctx.status)
    flush_verdicts()

    Agent.update(agent, &%{&1 | status: "running"})
    assert_receive {:leak_check, 2}, 1_000
    assert_receive {:torrents_ready, 51413}, 1_000
    assert %Status{vpn: {:up, _}} = Status.get(ctx.status)
  end

  test "gluetun going unreachable after up blocks torrents", ctx do
    gluetun(ctx.bypass, "running", 0)
    start_vpn(ctx, :ok)
    assert_receive {:torrents_ready, 51413}, 1_000

    Bypass.down(ctx.bypass)
    assert_receive {:torrents_blocked, :vpn_unreachable}, 1_000
    assert %Status{vpn: {:down, :vpn_unreachable}} = Status.get(ctx.status)
  end

  test "a recovered tunnel re-puts its forwarded port with a fresh since", ctx do
    agent = mutable_gluetun(ctx.bypass, %{status: "running", ip: "203.0.113.1", port: 40_123})
    start_vpn(ctx, :ok)
    assert_receive {:torrents_ready, 40_123}, 1_000
    {:forwarded, 40_123, first} = Status.get(ctx.status).port
    flush_verdicts()

    Agent.update(agent, &%{&1 | status: "stopped"})
    assert_receive {:torrents_blocked, _}, 1_000
    flush_verdicts()
    Agent.update(agent, &%{&1 | status: "running"})
    assert_receive {:torrents_ready, 40_123}, 1_000

    assert {:forwarded, 40_123, second} = Status.get(ctx.status).port
    assert DateTime.compare(second, first) == :gt
  end

  test "the leak check is given gluetun's public address", ctx do
    gluetun(ctx.bypass, "running", 0)
    test_pid = self()

    start_vpn(ctx, fn public_ip ->
      send(test_pid, {:leak_check_ip, public_ip})
      :ok
    end)

    assert_receive {:leak_check_ip, "203.0.113.9"}, 1_000
  end

  test "a failed port forward read keeps the forwarded port and reports it", ctx do
    agent = mutable_gluetun(ctx.bypass, %{status: "running", ip: "203.0.113.1", port: 40_123})
    start_vpn(ctx, :ok)
    assert_receive {:torrents_ready, 40_123}, 1_000

    Agent.update(agent, &%{&1 | port: :error})
    flush_verdicts()
    refute_receive {:torrents_ready, 51413}, 300

    assert %Status{port: {:failed, {:port_forward_failed, message}, 40_123}} =
             Status.get(ctx.status)

    assert message =~ "500"
  end

  test "a forwarded port that reads back as 0 is a failure, not the static port", ctx do
    agent = mutable_gluetun(ctx.bypass, %{status: "running", ip: "203.0.113.1", port: 40_123})
    start_vpn(ctx, :ok)
    assert_receive {:torrents_ready, 40_123}, 1_000

    Agent.update(agent, &%{&1 | port: 0})
    flush_verdicts()
    assert_receive {:torrents_ready, 40_123}, 1_000
    refute_receive {:torrents_ready, 51413}, 200
    assert %Status{port: {:failed, {:port_forward_failed, _}, 40_123}} = Status.get(ctx.status)

    # Forwarding comes back on a new port.
    Agent.update(agent, &%{&1 | port: 40_200})
    assert_receive {:torrents_ready, 40_200}, 1_000
    assert %Status{port: {:forwarded, 40_200, _}} = Status.get(ctx.status)
  end

  test "a failed port forward read without an earlier forward uses the static port", ctx do
    mutable_gluetun(ctx.bypass, %{status: "running", ip: "203.0.113.1", port: :error})
    start_vpn(ctx, :ok)
    assert_receive {:torrents_ready, 51413}, 1_000
    assert %Status{port: {:static, 51413}} = Status.get(ctx.status)
  end

  test "the same error with a new timestamp is one transition", ctx do
    log = Path.join(ctx.dir, "gluetun.log")
    File.write!(log, "2026-11-04T19:52:12Z ERROR [vpn] auth failed\n")
    gluetun(ctx.bypass, "stopped", 0)
    start_vpn(ctx, :ok)

    assert_receive {:vpn_status, %Status{vpn: {:down, {:vpn_down, "ERROR [vpn] auth failed"}}}},
                   1_000

    File.write!(log, "2026-11-04T19:52:42Z ERROR [vpn] auth failed\n")
    # Several polls (50ms apart) read the new timestamp.
    refute_receive {:vpn_status, %Status{vpn: {:down, _}}}, 400
  end

  test "an unreachable gluetun shows the last error from its log", ctx do
    File.write!(
      Path.join(ctx.dir, "gluetun.log"),
      "INFO starting\nERROR VPN settings: wireguard private key is missing\n"
    )

    Bypass.down(ctx.bypass)
    start_vpn(ctx, :ok)

    assert_receive {:torrents_blocked,
                    {:vpn_down, "ERROR VPN settings: wireguard private key is missing"}},
                   1_000
  end

  test "only the tail of the gluetun log is read", ctx do
    filler = String.duplicate("INFO filler line that pads the log\n", 3_000)
    log = Path.join(ctx.dir, "gluetun.log")
    File.write!(log, "ERROR old failure outside the tail\n" <> filler)

    Bypass.down(ctx.bypass)
    start_vpn(ctx, :ok)
    assert_receive {:torrents_blocked, :vpn_unreachable}, 1_000
  end

  test "a transition into a down state is logged once, not on every poll", ctx do
    File.write!(Path.join(ctx.dir, "preflight"), "net_admin=missing\ntun=ok\n")

    log =
      capture_log(fn ->
        start_vpn(ctx, :ok)
        # Several 50ms polls.
        Process.sleep(300)
      end)

    occurrences = log |> String.split("needs the NET_ADMIN capability") |> length()
    assert occurrences - 1 == 1
  end

  describe "applied settings gate" do
    defp loop(hash, dropped \\ [], invalid \\ 0),
      do: fn -> {:ok, %{hash: hash, dropped: dropped, invalid: invalid}} end

    test "a stale loop-status hash keeps torrents blocked and reports connecting", ctx do
      gluetun(ctx.bypass, "running", 40_123)
      ctx = Map.put(ctx, :vpn_opts, expected_hash: "new", loop_status_fun: loop("old"))
      start_vpn(ctx, :ok)

      assert_receive {:torrents_blocked, _}, 1_000
      Process.sleep(300)
      refute_received {:torrents_ready, _}
      assert %Status{vpn: :connecting} = Status.get(ctx.status)
    end

    test "an unreadable loop-status counts as a mismatch", ctx do
      gluetun(ctx.bypass, "running", 40_123)
      ctx = Map.put(ctx, :vpn_opts, expected_hash: "new", loop_status_fun: fn -> :error end)
      start_vpn(ctx, :ok)

      Process.sleep(300)
      refute_received {:torrents_ready, _}
      assert %Status{vpn: :connecting} = Status.get(ctx.status)
    end

    test "past the apply timeout the VPN is down with :vpn_apply_timeout", ctx do
      gluetun(ctx.bypass, "running", 40_123)

      ctx =
        Map.put(ctx, :vpn_opts,
          expected_hash: "new",
          loop_status_fun: loop("old"),
          apply_timeout_ms: 0
        )

      start_vpn(ctx, :ok)

      assert_receive {:torrents_blocked, :vpn_apply_timeout}, 1_000
      refute_received {:torrents_ready, _}
      assert %Status{vpn: {:down, :vpn_apply_timeout}} = Status.get(ctx.status)
    end

    test "a later hash match recovers after the timeout", ctx do
      gluetun(ctx.bypass, "running", 40_123)
      agent = start_state("old")

      ctx =
        Map.put(ctx, :vpn_opts,
          expected_hash: "new",
          loop_status_fun: fn ->
            {:ok, %{hash: Agent.get(agent, & &1), dropped: [], invalid: 0}}
          end,
          apply_timeout_ms: 0
        )

      start_vpn(ctx, :ok)
      assert_receive {:torrents_blocked, :vpn_apply_timeout}, 1_000
      Agent.update(agent, fn _ -> "new" end)
      assert_receive {:torrents_ready, 40_123}, 1_000
      assert %Status{vpn: {:up, _}} = Status.get(ctx.status)
    end

    test "a matching hash with dropped keys is a rejection", ctx do
      gluetun(ctx.bypass, "running", 40_123)
      ctx = Map.put(ctx, :vpn_opts, expected_hash: "new", loop_status_fun: loop("new", ["X"]))
      start_vpn(ctx, :ok)

      assert_receive {:torrents_blocked, {:vpn_settings_rejected, ["X"]}}, 1_000
      refute_received {:torrents_ready, _}
      assert %Status{vpn: {:down, {:vpn_settings_rejected, ["X"]}}} = Status.get(ctx.status)
    end

    test "invalid lines are appended to the rejected keys", ctx do
      gluetun(ctx.bypass, "running", 40_123)
      ctx = Map.put(ctx, :vpn_opts, expected_hash: "new", loop_status_fun: loop("new", ["X"], 2))
      start_vpn(ctx, :ok)

      assert_receive {:torrents_blocked, {:vpn_settings_rejected, ["X", "2 invalid lines"]}},
                     1_000
    end

    test "a matching hash with nothing dropped takes the normal up path", ctx do
      gluetun(ctx.bypass, "running", 40_123)
      ctx = Map.put(ctx, :vpn_opts, expected_hash: "new", loop_status_fun: loop("new"))
      start_vpn(ctx, :ok)

      assert_receive {:torrents_ready, 40_123}, 1_000
    end

    test "the default loop-status reader parses hash, dropped and invalid", ctx do
      gluetun(ctx.bypass, "running", 40_123)

      File.write!(
        Path.join(ctx.dir, "loop-status"),
        "hash=abc\ndropped=A,B\ninvalid=1\nfoo=bar\n"
      )

      ctx = Map.put(ctx, :vpn_opts, expected_hash: "abc")
      start_vpn(ctx, :ok)

      assert_receive {:torrents_blocked, {:vpn_settings_rejected, ["A", "B", "1 invalid lines"]}},
                     1_000
    end
  end

  # Drops queued engine messages: the gate also stops the engine on boot and
  # calls it on every poll, so earlier messages must not satisfy later asserts.
  defp flush_verdicts do
    receive do
      {:torrents_ready, _} -> flush_verdicts()
      {:torrents_listen, _, _} -> flush_verdicts()
      {:torrents_blocked, _} -> flush_verdicts()
    after
      0 -> :ok
    end
  end

  defp drain_broadcasts(acc) do
    receive do
      {:vpn_status, status} -> drain_broadcasts([status | acc])
    after
      0 -> Enum.reverse(acc)
    end
  end
end
