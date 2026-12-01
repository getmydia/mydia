defmodule Mydia.Vpn.LeakCheckTest do
  use ExUnit.Case, async: true

  alias Mydia.Vpn.LeakCheck

  @proxy_headers [{"proxy-authorization", "Basic " <> Base.encode64("mydia:pw")}]

  # The torrent side alone, as before the proxy side existed.
  defp run(torrent, mydia) do
    LeakCheck.run(
      sides: [:torrent],
      relay_url: "https://relay.invalid",
      torrent_ip_fun: fn "https://relay.invalid/ip" -> torrent end,
      mydia_ip_fun: fn "https://relay.invalid/ip" -> mydia end
    )
    |> Map.fetch!(:torrent)
  end

  test "different addresses pass" do
    assert run({:ok, "203.0.113.9"}, {:ok, "198.51.100.7"}) == :ok
  end

  test "the same address is a leak" do
    assert run({:ok, "198.51.100.7"}, {:ok, "198.51.100.7"}) == {:error, :leak_detected}
  end

  # A request that never got an answer says nothing about where traffic goes,
  # so it is reported apart from a verdict: the gate treats the two differently.
  test "a failed torrent-side request makes the check unreachable" do
    assert run({:unreachable, "timeout"}, {:ok, "198.51.100.7"}) ==
             {:error, {:leak_check_unreachable, "timeout"}}
  end

  test "a failed Mydia-side request makes the check unreachable" do
    assert run({:ok, "203.0.113.9"}, {:unreachable, "nxdomain"}) ==
             {:error, {:leak_check_unreachable, "nxdomain"}}
  end

  test "an answer that is not an address is a failed check, not an unreachable one" do
    assert run({:error, "unexpected relay response"}, {:ok, "198.51.100.7"}) ==
             {:error, {:leak_check_failed, "unexpected relay response"}}
  end

  @invalid {:error, {:leak_check_failed, "invalid address from relay"}}

  test "a nil address on the torrent side fails closed" do
    assert run({:ok, nil}, {:ok, "198.51.100.7"}) == @invalid
  end

  test "a nil address on the Mydia side fails closed" do
    assert run({:ok, "203.0.113.9"}, {:ok, nil}) == @invalid
  end

  test "an empty address on either side fails closed" do
    assert run({:ok, ""}, {:ok, "198.51.100.7"}) == @invalid
    assert run({:ok, "203.0.113.9"}, {:ok, ""}) == @invalid
  end

  test "a non-address string on either side fails closed" do
    assert run({:ok, "garbage"}, {:ok, "198.51.100.7"}) == @invalid
    assert run({:ok, "203.0.113.9"}, {:ok, "garbage"}) == @invalid
  end

  test "invalid UTF-8 on either side fails closed without raising" do
    assert run({:ok, <<0xFF, 0xFE>>}, {:ok, "198.51.100.7"}) == @invalid
    assert run({:ok, "203.0.113.9"}, {:ok, <<0xFF, 0xFE>>}) == @invalid
  end

  test "the same IPv6 address written differently is a leak" do
    assert run({:ok, "2001:db8::1"}, {:ok, "2001:db8:0:0:0:0:0:1"}) == {:error, :leak_detected}
  end

  defp run_expecting(torrent, mydia, expected_ip) do
    LeakCheck.run(
      sides: [:torrent],
      relay_url: "https://relay.invalid",
      expected_ip: expected_ip,
      torrent_ip_fun: fn _url -> torrent end,
      mydia_ip_fun: fn _url -> mydia end
    )
    |> Map.fetch!(:torrent)
  end

  test "the torrent side must use the VPN's public address when gluetun reports one" do
    assert run_expecting({:ok, "203.0.113.9"}, {:ok, "198.51.100.7"}, "203.0.113.9") == :ok

    assert run_expecting({:ok, "203.0.113.5"}, {:ok, "198.51.100.7"}, "203.0.113.9") ==
             {:error, {:leak_check_failed, "torrent traffic is not using the VPN address"}}
  end

  # An unreachable result is tolerated by Vpn, so a bad torrent answer must
  # never be masked by Mydia's request failing afterwards.
  test "a wrong torrent address fails the check even when Mydia's side is unreachable" do
    assert run_expecting({:ok, "203.0.113.5"}, {:unreachable, "socket closed"}, "203.0.113.9") ==
             {:error, {:leak_check_failed, "torrent traffic is not using the VPN address"}}
  end

  test "a malformed torrent address fails the check even when Mydia's side is unreachable" do
    assert run_expecting({:ok, "garbage"}, {:unreachable, "socket closed"}, "203.0.113.9") ==
             @invalid
  end

  @fake_vpn_exec Path.expand("../../support/fixtures/fake_vpn_exec.sh", __DIR__)

  # These run the real curl the container ships (through `vpn-exec`) against a
  # raw TCP server, so curl's retry and output handling are what is tested.
  describe "the torrent-side request" do
    @describetag skip: is_nil(System.find_executable("curl")) && "curl not on PATH"

    # Serves one canned response per connection, in order, closing each.
    defp relay(responses) do
      {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, reuseaddr: true])
      {:ok, port} = :inet.port(listen)

      start_supervised!(
        {Task,
         fn ->
           Enum.each(responses, fn response ->
             {:ok, socket} = :gen_tcp.accept(listen)
             {:ok, _request} = :gen_tcp.recv(socket, 0, 5_000)
             :ok = :gen_tcp.send(socket, response)
             :gen_tcp.close(socket)
           end)
         end}
      )

      "http://127.0.0.1:#{port}"
    end

    defp http_200(body, length \\ nil) do
      "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n" <>
        "Content-Length: #{length || byte_size(body)}\r\nConnection: close\r\n\r\n" <> body
    end

    defp torrent_side(relay_url) do
      LeakCheck.run(
        sides: [:torrent],
        relay_url: relay_url,
        vpn_exec: @fake_vpn_exec,
        mydia_ip_fun: fn _url -> {:ok, "198.51.100.7"} end
      )
      |> Map.fetch!(:torrent)
    end

    # curl cannot take back a partial body written to a pipe, and its
    # diagnostics share BoundedCommand's output; writing to a file it truncates
    # before retrying leaves only the successful attempt's body.
    test "a body cut short is retried and only the complete body is decoded" do
      url =
        relay([
          http_200(~s({"ip":), 40),
          http_200(~s({\n  "ip": "203.0.113.9"\n}\n))
        ])

      assert torrent_side(url) == :ok
    end

    test "a relay that keeps failing is unreachable, with curl's diagnostics" do
      url =
        relay(List.duplicate("HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n", 3))

      assert {:error, {:leak_check_unreachable, message}} = torrent_side(url)
      assert message =~ "503"
    end
  end

  test "an unparseable VPN address fails closed" do
    assert run_expecting({:ok, "203.0.113.9"}, {:ok, "198.51.100.7"}, "garbage") ==
             {:error, {:leak_check_failed, "torrent traffic is not using the VPN address"}}
  end

  test "the same address on both sides is still a leak when it matches the VPN address" do
    assert run_expecting({:ok, "203.0.113.9"}, {:ok, "203.0.113.9"}, "203.0.113.9") ==
             {:error, :leak_detected}
  end

  test "a trailing slash on the relay URL is not doubled" do
    # The fns only match the single-slash URL, so a doubled slash raises.
    assert LeakCheck.run(
             sides: [:torrent],
             relay_url: "https://relay.invalid/",
             torrent_ip_fun: fn "https://relay.invalid/ip" -> {:ok, "203.0.113.9"} end,
             mydia_ip_fun: fn "https://relay.invalid/ip" -> {:ok, "198.51.100.7"} end
           ).torrent == :ok
  end

  describe "the Mydia-side request" do
    defp mydia_side(plug) do
      LeakCheck.run(
        sides: [:torrent],
        relay_url: "https://relay.invalid",
        torrent_ip_fun: fn _url -> {:ok, "203.0.113.9"} end,
        mydia_req_options: [plug: plug, retry_log_level: false]
      )
      |> Map.fetch!(:torrent)
    end

    defp counting_plug(responses) do
      counter = :counters.new(1, [])

      plug = fn conn ->
        :counters.add(counter, 1, 1)
        responses.(:counters.get(counter, 1), conn)
      end

      {plug, counter}
    end

    defp ok_ip(conn), do: Req.Test.json(conn, %{"ip" => "198.51.100.7"})

    # Cloudflare closes idle keep-alive connections; a pooled one can be
    # handed out just as it closes. One such request must not fail the check.
    test "a closed connection is retried" do
      {plug, counter} =
        counting_plug(fn
          1, conn -> Req.Test.transport_error(conn, :closed)
          _, conn -> ok_ip(conn)
        end)

      assert mydia_side(plug) == :ok
      assert :counters.get(counter, 1) == 2
    end

    test "a 5xx from the relay is retried" do
      {plug, _counter} =
        counting_plug(fn
          1, conn -> Plug.Conn.send_resp(conn, 502, "bad gateway")
          _, conn -> ok_ip(conn)
        end)

      assert mydia_side(plug) == :ok
    end

    test "a 200 whose body does not decode is a failed check, not retried" do
      {plug, counter} =
        counting_plug(fn _, conn ->
          conn
          |> Plug.Conn.put_resp_content_type("application/json")
          |> Plug.Conn.send_resp(200, "{")
        end)

      assert {:error, {:leak_check_failed, _}} = mydia_side(plug)
      assert :counters.get(counter, 1) == 1
    end

    test "a relay that never answers is unreachable after three attempts" do
      {plug, counter} = counting_plug(fn _, conn -> Req.Test.transport_error(conn, :closed) end)

      assert {:error, {:leak_check_unreachable, "socket closed"}} = mydia_side(plug)
      assert :counters.get(counter, 1) == 3
    end
  end

  describe "the proxy side" do
    defp both(torrent, proxy, mydia, sides \\ [:torrent, :proxy], expected \\ "203.0.113.9") do
      LeakCheck.run(
        sides: sides,
        relay_url: "https://relay.invalid",
        expected_ip: expected,
        torrent_ip_fun: fn "https://relay.invalid/ip" -> torrent end,
        proxy_ip_fun: fn "https://relay.invalid/ip" -> proxy end,
        mydia_ip_fun: fn "https://relay.invalid/ip" -> mydia end
      )
    end

    @vpn {:ok, "203.0.113.9"}
    @direct {:ok, "198.51.100.7"}

    test "passes when the proxied address is the VPN's and not Mydia's own" do
      assert both(@vpn, @vpn, @direct) == %{torrent: :ok, proxy: :ok}
    end

    test "alone, the torrent side is skipped and vpn-exec never runs" do
      assert LeakCheck.run(
               sides: [:proxy],
               relay_url: "https://relay.invalid",
               expected_ip: "203.0.113.9",
               torrent_ip_fun: fn _url -> flunk("vpn-exec ran") end,
               proxy_ip_fun: fn _url -> @vpn end,
               mydia_ip_fun: fn _url -> @direct end
             ) == %{torrent: :skipped, proxy: :ok}
    end

    test "the proxied address equal to Mydia's own is a proxy leak" do
      assert both(:unused, @direct, @direct, [:proxy], nil) ==
               %{torrent: :skipped, proxy: {:error, :proxy_leak_detected}}

      # Mydia itself behind the same VPN: the proxy proves nothing.
      assert both(:unused, @vpn, @vpn, [:proxy]) ==
               %{torrent: :skipped, proxy: {:error, :proxy_leak_detected}}
    end

    test "a proxied address other than the VPN's fails the proxy side" do
      assert %{proxy: {:error, {:proxy_leak_check_failed, _}}} =
               both(:unused, {:ok, "203.0.113.5"}, @direct, [:proxy])
    end

    test "a proxy that does not answer is unreachable" do
      assert %{proxy: {:error, {:proxy_leak_check_unreachable, "econnrefused"}}} =
               both(:unused, {:unreachable, "econnrefused"}, @direct, [:proxy])
    end

    test "a failed torrent side does not mark the proxy side failed" do
      assert both({:ok, "203.0.113.5"}, @vpn, @direct) == %{
               torrent:
                 {:error, {:leak_check_failed, "torrent traffic is not using the VPN address"}},
               proxy: :ok
             }

      assert both(@direct, @vpn, @direct, [:torrent, :proxy], nil) ==
               %{torrent: {:error, :leak_detected}, proxy: :ok}
    end

    test "a failed proxy side does not mark the torrent side failed" do
      assert both(@vpn, @direct, @direct, [:torrent, :proxy], nil) ==
               %{torrent: :ok, proxy: {:error, :proxy_leak_detected}}
    end

    # An ISP that blocks the relay is who routes requests through the VPN.
    test "Mydia's own request unanswered passes the proxy side on the VPN address alone" do
      assert both(@vpn, @vpn, {:unreachable, "nxdomain"}) == %{
               torrent: {:error, {:leak_check_unreachable, "nxdomain"}},
               proxy: {:ok, :direct_unreachable}
             }
    end

    test "Mydia's own request unanswered still fails a proxied address that is not the VPN's" do
      assert %{proxy: {:error, {:proxy_leak_check_failed, _}}} =
               both(:unused, {:ok, "203.0.113.5"}, {:unreachable, "nxdomain"}, [:proxy])
    end

    test "Mydia's own request unanswered is unreachable when gluetun reports no VPN address" do
      assert both(:unused, @vpn, {:unreachable, "nxdomain"}, [:proxy], nil) ==
               %{torrent: :skipped, proxy: {:error, {:proxy_leak_check_unreachable, "nxdomain"}}}
    end

    test "Mydia's own answer that does not parse still fails the proxy side" do
      assert %{proxy: {:error, {:proxy_leak_check_failed, _}}} =
               both(:unused, @vpn, {:ok, "not an address"}, [:proxy])
    end

    test "a proxied request unanswered is unreachable whatever Mydia's own request did" do
      assert %{proxy: {:error, {:proxy_leak_check_unreachable, "econnrefused"}}} =
               both(:unused, {:unreachable, "econnrefused"}, {:unreachable, "nxdomain"}, [:proxy])
    end

    # The proxy side's request goes through gluetun's proxy, which the routing
    # adapter must leave alone: it is tagged :direct and names its own proxy.
    test "the proxied request names gluetun's proxy and is tagged :direct" do
      test_pid = self()

      plug = fn conn ->
        send(test_pid, {:proxied, conn.private})
        Req.Test.json(conn, %{"ip" => "203.0.113.9"})
      end

      assert %{proxy: :ok} =
               LeakCheck.run(
                 sides: [:proxy],
                 relay_url: "https://relay.invalid",
                 expected_ip: "203.0.113.9",
                 proxy_headers: @proxy_headers,
                 proxy_req_options: [plug: plug],
                 mydia_ip_fun: fn _url -> @direct end
               )

      assert_received {:proxied, _private}

      request = LeakCheck.proxy_request(@proxy_headers)
      assert Mydia.Net.Egress.category(request) == :direct
      assert request.options.connect_options[:proxy] == {:http, "127.0.0.1", 47801, []}
      assert request.options.connect_options[:proxy_headers] == @proxy_headers
    end

    # gluetun's proxy takes only the generated credentials.
    test "without proxy credentials the proxy side fails without a request" do
      plug = fn _conn -> flunk("the proxy side sent a request without credentials") end

      for opts <- [[], [proxy_headers: []]] do
        assert %{
                 proxy: {:error, {:proxy_leak_check_failed, "no credentials for the VPN's proxy"}}
               } =
                 LeakCheck.run(
                   [
                     sides: [:proxy],
                     relay_url: "https://relay.invalid",
                     expected_ip: "203.0.113.9",
                     proxy_req_options: [plug: plug],
                     mydia_ip_fun: fn _url -> @direct end
                   ] ++ opts
                 )
      end
    end

    test "the proxy-authorization header reaches the proxy" do
      {:ok, proxy} = Mydia.Test.ConnectProxy.start(respond: {:status, 407})
      request = LeakCheck.proxy_request(@proxy_headers)

      connect =
        Keyword.put(request.options.connect_options, :proxy, {:http, "127.0.0.1", proxy.port, []})

      Req.get(request,
        url: "https://relay.example.test/ip",
        connect_options: connect,
        retry: false
      )

      assert [head] = Mydia.Test.ConnectProxy.heads(proxy.log)
      assert head =~ "CONNECT relay.example.test:443 HTTP/1.1\r\n"
      assert head =~ ~r/^proxy-authorization: Basic #{Base.encode64("mydia:pw")}\r$/mi
    end
  end
end
