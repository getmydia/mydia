defmodule Mydia.Plugins.Net.GateProxyTest do
  # DataCase: the gate emits an audit event. async: false because the proxy
  # config is global (persistent_term).
  use Mydia.DataCase, async: false

  alias Mydia.Config.Schema.Proxy, as: ProxyConfig
  alias Mydia.Net.Proxy
  alias Mydia.Plugins.Error
  alias Mydia.Plugins.Net.Gate
  alias Mydia.Test.ConnectProxy

  setup do
    previous = Proxy.current()
    on_exit(fn -> Proxy.put_config(previous) end)
    :ok
  end

  defp use_proxy(port) do
    {:ok, config} =
      Proxy.effective(%ProxyConfig{url: "http://127.0.0.1:#{port}"}, fn _ -> nil end)

    Proxy.put_config(config)
  end

  # 203.0.113.10 is an RFC 5737 documentation address: public as far as the
  # Gate is concerned, and on Mydia.RelayGuard's allowlist, so the pinned
  # request reaches the adapter. The proxy answers 403, so nothing leaves the
  # machine.
  test "gate request is tunnelled to the validated IP" do
    {:ok, proxy} = ConnectProxy.start(respond: {:status, 403})
    use_proxy(proxy.port)

    assert {:error, %Error{}} =
             Gate.request("https://tracker.example.test/",
               allowed_hosts: ["tracker.example.test"],
               resolver: fn _ -> {:ok, [{203, 0, 113, 10}]} end
             )

    assert [first | _] = ConnectProxy.requests(proxy.log)
    assert first == "CONNECT 203.0.113.10:443 HTTP/1.1"
  end

  # For plain http Mint writes the absolute-form request line from :hostname,
  # which would let the proxy resolve the name itself and undo the pinning. The
  # proxy must only ever be asked for the validated IP.
  test "plain-http gate request asks the proxy for the validated IP, not the name" do
    {:ok, proxy} = ConnectProxy.start(respond: {:status, 403})
    use_proxy(proxy.port)

    assert {:ok, %{status: 403}} =
             Gate.request("http://tracker.example.test:8080/x",
               allowed_hosts: ["tracker.example.test"],
               resolver: fn _ -> {:ok, [{203, 0, 113, 10}]} end
             )

    assert [first] = ConnectProxy.requests(proxy.log)
    assert first == "GET http://203.0.113.10:8080/x HTTP/1.1"
    refute first =~ "tracker.example.test"
  end

  test "gate still refuses a private target when a proxy is configured" do
    {:ok, proxy} = ConnectProxy.start(respond: :forward)
    use_proxy(proxy.port)

    assert {:error, %Error{type: :blocked}} =
             Gate.request("https://tracker.example.test/",
               allowed_hosts: ["tracker.example.test"],
               resolver: fn _ -> {:ok, [{10, 0, 0, 5}]} end
             )

    assert ConnectProxy.requests(proxy.log) == []
  end

  # An approved endpoint may resolve to a private or loopback address. The gate
  # pins the URL to that IP and passes the real name in :hostname; a name with
  # a dot would otherwise be proxied, and the proxy cannot reach the LAN (or
  # its own loopback). The pinned private IP keeps the request direct.
  test "an approved endpoint pinned to a private address goes direct" do
    {:ok, proxy} = ConnectProxy.start(respond: {:status, 403})
    use_proxy(proxy.port)

    bypass = Bypass.open()
    Bypass.expect_once(bypass, "GET", "/identity", fn conn -> Plug.Conn.resp(conn, 200, "ok") end)

    assert {:ok, %{status: 200}} =
             Gate.request("http://plex.home.example:#{bypass.port}/identity",
               allowed_hosts: [],
               approved_endpoints: [
                 %{"scheme" => "http", "host" => "plex.home.example", "port" => bypass.port}
               ],
               resolver: fn _ -> {:ok, [{127, 0, 0, 1}]} end
             )

    assert ConnectProxy.requests(proxy.log) == []
  end

  # The pinned private request went direct, so its failure is not the proxy's.
  test "a direct failure on an approved private endpoint does not blame the proxy" do
    {:ok, proxy} = ConnectProxy.start(respond: {:status, 403})
    use_proxy(proxy.port)

    {:ok, socket} = :gen_tcp.listen(0, ip: {127, 0, 0, 1})
    {:ok, port} = :inet.port(socket)
    :ok = :gen_tcp.close(socket)

    assert {:error, %Error{type: :network_error, message: message}} =
             Gate.request("http://plex.home.example:#{port}/identity",
               allowed_hosts: [],
               approved_endpoints: [
                 %{"scheme" => "http", "host" => "plex.home.example", "port" => port}
               ],
               resolver: fn _ -> {:ok, [{127, 0, 0, 1}]} end
             )

    refute message =~ "proxy"
    assert ConnectProxy.requests(proxy.log) == []
  end

  test "a proxy that wants credentials is named in the network error" do
    {:ok, proxy} = ConnectProxy.start(respond: {:status, 407})
    use_proxy(proxy.port)

    assert {:error, %Error{type: :network_error, message: message}} =
             Gate.request("https://tracker.example.test/",
               allowed_hosts: ["tracker.example.test"],
               resolver: fn _ -> {:ok, [{203, 0, 113, 10}]} end
             )

    assert message == "proxy 127.0.0.1:#{proxy.port} requires authentication"
  end

  describe "resolver choice by route" do
    defp use_vpn_target(port, ready?) do
      {:ok, config} =
        Proxy.effective(%ProxyConfig{url: "http://127.0.0.1:#{port}"}, fn _ -> nil end)

      Proxy.put_config(%{config | target: :vpn})
      Mydia.Vpn.put_proxy_ready(ready?)
      Mydia.Vpn.put_proxy_headers([{"proxy-authorization", "Basic bXlkaWE6cHc="}])

      on_exit(fn ->
        Mydia.Vpn.put_proxy_ready(false)
        Mydia.Vpn.put_proxy_headers([])
      end)
    end

    defp tracking_resolver(label, answer \\ {:ok, [{203, 0, 113, 10}]}) do
      test = self()

      fn _host ->
        send(test, {:resolved_by, label})
        answer
      end
    end

    test "VPN target ready: the tunneled resolver answers, the system one is not called" do
      {:ok, proxy} = ConnectProxy.start(respond: {:status, 403})
      use_vpn_target(proxy.port, true)

      Gate.request("https://tracker.example.test/",
        allowed_hosts: ["tracker.example.test"],
        egress: :indexers,
        resolver: tracking_resolver(:system),
        tunneled_resolver: tracking_resolver(:tunneled)
      )

      assert_received {:resolved_by, :tunneled}
      refute_received {:resolved_by, :system}
    end

    test "VPN target not ready: fails with the VPN message and resolves nothing" do
      {:ok, proxy} = ConnectProxy.start(respond: {:status, 403})
      use_vpn_target(proxy.port, false)

      assert {:error, %Error{type: :network_error, message: message}} =
               Gate.request("https://tracker.example.test/",
                 allowed_hosts: ["tracker.example.test"],
                 egress: :indexers,
                 resolver: tracking_resolver(:system),
                 tunneled_resolver: tracking_resolver(:tunneled)
               )

      assert message == "Built-in VPN is not connected"
      refute_received {:resolved_by, _}
      assert ConnectProxy.requests(proxy.log) == []
    end

    test "URL proxy target: the system resolver, as before" do
      {:ok, proxy} = ConnectProxy.start(respond: {:status, 403})
      use_proxy(proxy.port)

      Gate.request("https://tracker.example.test/",
        allowed_hosts: ["tracker.example.test"],
        egress: :indexers,
        resolver: tracking_resolver(:system),
        tunneled_resolver: tracking_resolver(:tunneled)
      )

      assert_received {:resolved_by, :system}
      refute_received {:resolved_by, :tunneled}
    end

    test "no proxy configured: the system resolver" do
      Proxy.put_config(nil)

      # A direct route would connect to whatever the resolver answers, so it
      # answers nothing: the request stops before any connection.
      assert {:error, %Error{details: %{dispatched: false}}} =
               Gate.request("https://tracker.example.test/",
                 allowed_hosts: ["tracker.example.test"],
                 egress: :indexers,
                 resolver: tracking_resolver(:system, {:error, :nxdomain}),
                 tunneled_resolver: tracking_resolver(:tunneled)
               )

      assert_received {:resolved_by, :system}
      refute_received {:resolved_by, :tunneled}
    end
  end
end
