defmodule Mydia.Net.ProxyTest do
  use ExUnit.Case, async: false

  alias Mydia.Config.Schema.Proxy, as: ProxyConfig
  alias Mydia.Net.Proxy
  alias Mydia.Net.Proxy.TestResult

  @bypass "example.org,.corp.test,203.0.113.7,198.51.100.0/24,fd00::/8"

  defp getenv(env), do: fn name -> Map.get(env, name) end

  defp build(url, bypass \\ nil, env \\ %{}) do
    {:ok, config} = Proxy.effective(%ProxyConfig{url: url, bypass: bypass}, getenv(env))
    config
  end

  setup do
    on_exit(fn -> Proxy.put_config(nil) end)
  end

  describe "effective/2 url precedence" do
    test "layered url beats every standard variable" do
      env = %{"HTTPS_PROXY" => "http://env:1"}
      config = build("http://cfg:2", nil, env)
      assert config.endpoint == "cfg:2"
      assert config.url_from == :config
    end

    test "HTTPS_PROXY > https_proxy > HTTP_PROXY > http_proxy" do
      all = %{
        "HTTPS_PROXY" => "http://a:1",
        "https_proxy" => "http://b:1",
        "HTTP_PROXY" => "http://c:1",
        "http_proxy" => "http://d:1"
      }

      for {drop, expected} <- [
            {[], "a:1"},
            {["HTTPS_PROXY"], "b:1"},
            {["HTTPS_PROXY", "https_proxy"], "c:1"},
            {["HTTPS_PROXY", "https_proxy", "HTTP_PROXY"], "d:1"}
          ] do
        config = build(nil, nil, Map.drop(all, drop))
        assert config.endpoint == expected
        assert config.url_from == :standard_env
      end
    end

    test "empty values are treated as unset" do
      config = build("", nil, %{"HTTPS_PROXY" => "", "http_proxy" => "http://d:1"})
      assert config.endpoint == "d:1"
    end

    test "nothing set gives nil" do
      assert {:ok, nil} = Proxy.effective(%ProxyConfig{}, getenv(%{}))
      assert {:ok, nil} = Proxy.effective(nil, getenv(%{}))
    end
  end

  describe "effective/2 target and categories" do
    alias Mydia.Config.Schema, as: AppSchema
    alias Mydia.Config.Schema.Vpn

    defp full(proxy, vpn_enabled), do: %AppSchema{proxy: proxy, vpn: %Vpn{enabled: vpn_enabled}}

    test "target vpn resolves to the built-in proxy without a url" do
      assert {:ok, config} =
               Proxy.effective(full(%ProxyConfig{target: :vpn}, true), getenv(%{}))

      assert config.target == :vpn
      assert config.endpoint == "127.0.0.1:47801"
      assert config.proxy == {:http, "127.0.0.1", 47801, []}
      assert config.display_url == "Built-in VPN"
    end

    test "target vpn takes the port from vpn.proxy_port" do
      config = %AppSchema{
        proxy: %ProxyConfig{target: :vpn},
        vpn: %Vpn{enabled: true, proxy_port: 50001}
      }

      assert {:ok, effective} = Proxy.effective(config, getenv(%{}))
      assert effective.proxy == {:http, "127.0.0.1", 50001, []}
      assert effective.endpoint == "127.0.0.1:50001"
    end

    test "target vpn ignores proxy.url and the standard variables but keeps bypass" do
      proxy = %ProxyConfig{target: :vpn, url: "http://cfg:1"}
      env = %{"HTTPS_PROXY" => "http://env:2", "NO_PROXY" => "example.org"}
      assert {:ok, config} = Proxy.effective(full(proxy, true), getenv(env))
      assert config.endpoint == "127.0.0.1:47801"
      assert config.bypass_from == :standard_env
      assert config.bypass != []
    end

    test "target vpn without the vpn section is marked unavailable, not dropped" do
      assert {:ok, config} =
               Proxy.effective(full(%ProxyConfig{target: :vpn}, false), getenv(%{}))

      assert config.unavailable == :vpn_target_without_vpn
      assert config.target == :vpn
      assert config.endpoint == "127.0.0.1:47801"
    end

    test "refresh caches the unavailable struct and records the error" do
      import ExUnit.CaptureLog

      capture_log(fn ->
        assert :ok = Proxy.refresh(full(%ProxyConfig{target: :vpn}, false), getenv(%{}))
      end)

      assert %Proxy{unavailable: :vpn_target_without_vpn} = Proxy.current()
      assert {"proxy.target", reason} = Proxy.config_error()
      assert reason =~ "not configured"
    end

    test "categories default to all three, and a toggle removes one" do
      assert build("http://p:1").categories == MapSet.new([:indexers, :metadata, :other])

      assert {:ok, config} =
               Proxy.effective(
                 %ProxyConfig{url: "http://p:1", indexers: false},
                 getenv(%{})
               )

      assert config.categories == MapSet.new([:metadata, :other])
      assert config.target == :url
    end
  end

  describe "effective/2 bypass precedence" do
    test "layered beats NO_PROXY beats no_proxy" do
      env = %{"NO_PROXY" => "env.test", "no_proxy" => "lower.test"}
      c = build("http://p:1", "cfg.test", env)
      assert c.bypass_from == :config
      assert c.bypass == [{:domain, "cfg.test"}]

      c = build("http://p:1", nil, env)
      assert c.bypass_from == :standard_env
      assert c.bypass == [{:domain, "env.test"}]

      c = build("http://p:1", nil, %{"no_proxy" => "lower.test"})
      assert c.bypass == [{:domain, "lower.test"}]
      assert c.bypass_from == :standard_env
    end

    test "none when neither is set" do
      c = build("http://p:1")
      assert c.bypass_from == :none
      assert c.bypass == []
    end
  end

  describe "effective/2 url parsing" do
    test "default ports" do
      assert build("http://prizrak").proxy == {:http, "prizrak", 80, []}
      assert build("https://p").proxy == {:https, "p", 443, []}
    end

    test "credentials become a header and are masked" do
      c = build("http://u:p%40ss@h:1")
      assert c.proxy == {:http, "h", 1, []}
      assert c.headers == [{"proxy-authorization", "Basic " <> Base.encode64("u:p@ss")}]
      assert c.display_url == "http://u:****@h:1"
      assert c.endpoint == "h:1"
    end

    test "no credentials means no headers" do
      c = build("http://h:1")
      assert c.headers == []
      assert c.display_url == "http://h:1"
    end

    test "a user without a password is shown bare, with no mask" do
      assert build("http://u@h:1").display_url == "http://u@h:1"
      assert build("http://u:@h:1").display_url == "http://u@h:1"
    end

    test "unsupported scheme in a standard variable is an error naming the variable" do
      assert {:error, "unsupported proxy URL in HTTP_PROXY: socks5 is not supported"} =
               Proxy.effective(%ProxyConfig{}, getenv(%{"HTTP_PROXY" => "socks5://x:1"}))
    end

    test "errors never leak credentials" do
      assert {:error, msg} =
               Proxy.effective(
                 %ProxyConfig{},
                 getenv(%{"HTTP_PROXY" => "socks5://u:secret@x:1"})
               )

      refute msg =~ "secret"

      assert {:error, msg} =
               Proxy.effective(%ProxyConfig{}, getenv(%{"HTTP_PROXY" => "http://u:secret@:1"}))

      refute msg =~ "secret"

      assert {:error, msg} =
               Proxy.effective(%ProxyConfig{}, getenv(%{"HTTP_PROXY" => "u:secret@x:1"}))

      refute msg =~ "secret"
      refute msg =~ "u:"
      refute msg =~ "not supported"
    end

    test "a schemeless URL gets the generic message" do
      assert {:error,
              "invalid proxy URL in HTTP_PROXY: expected http://host:port or https://host:port"} =
               Proxy.effective(%ProxyConfig{}, getenv(%{"HTTP_PROXY" => "host:3128"}))
    end

    # URI.parse/1 turns these into port nil, the default port, or the wrong host.
    test "a bad port is an error, never a silent default" do
      for url <- [
            "http://proxy:99999",
            "http://proxy:abc",
            "http://proxy:0",
            "http://proxy:",
            "http://user:p#ss@proxy:3128"
          ] do
        assert {:error, msg} = Proxy.effective(%ProxyConfig{}, getenv(%{"HTTP_PROXY" => url})),
               url

        assert msg ==
                 "invalid proxy URL in HTTP_PROXY: the port must be a number from 1 to 65535"
      end
    end
  end

  describe "parse_url/1" do
    test "accepts http and https, with or without port and credentials" do
      assert {:ok, %URI{scheme: "http", host: "p", port: 3128}} = Proxy.parse_url("http://p:3128")
      assert {:ok, %URI{scheme: "https", host: "p", port: 443}} = Proxy.parse_url("https://p")

      assert {:ok, %URI{host: "::1", port: 8080}} = Proxy.parse_url("http://[::1]:8080")
      assert {:ok, %URI{host: "::1", port: 80}} = Proxy.parse_url("http://[::1]")

      assert {:ok, %URI{host: "h", port: 1, userinfo: "u:p%40ss"}} =
               Proxy.parse_url("http://u:p%40ss@h:1")
    end

    test "classifies what is wrong" do
      assert Proxy.parse_url("socks5://p:1080") == {:error, {:unsupported_scheme, "socks5"}}
      assert Proxy.parse_url("host:3128") == {:error, :invalid}
      assert Proxy.parse_url("http://") == {:error, :invalid}
      assert Proxy.parse_url("http://proxy:99999") == {:error, :invalid_port}
      assert Proxy.parse_url("http://[::1]:x") == {:error, :invalid_port}
    end
  end

  describe "refresh/2" do
    import ExUnit.CaptureLog

    defp schema(proxy), do: %Mydia.Config.Schema{proxy: proxy}

    test "an unusable standard variable goes direct, is logged, and is reported" do
      log =
        capture_log(fn ->
          assert :ok =
                   Proxy.refresh(
                     schema(%ProxyConfig{}),
                     getenv(%{"HTTPS_PROXY" => "socks5://u:secret@p:1080"})
                   )
        end)

      assert log =~ "Ignoring outbound proxy"
      refute log =~ "secret"
      assert Proxy.current() == nil
      assert Proxy.config_error() == {"HTTPS_PROXY", "socks5 is not supported"}

      assert :ok = Proxy.refresh(schema(%ProxyConfig{}), getenv(%{"HTTPS_PROXY" => "http://p:1"}))
      assert Proxy.current().endpoint == "p:1"
      assert Proxy.config_error() == nil
    end

    test "put_config/1 clears a stored error" do
      capture_log(fn ->
        Proxy.refresh(schema(nil), getenv(%{"HTTP_PROXY" => "http://p:99999"}))
      end)

      assert {"HTTP_PROXY", "the port must be a number from 1 to 65535"} = Proxy.config_error()
      Proxy.put_config(nil)
      assert Proxy.config_error() == nil
    end

    test "the default getenv comes from the :proxy_getenv application env" do
      previous = Application.fetch_env(:mydia, :proxy_getenv)

      on_exit(fn ->
        case previous do
          {:ok, fun} -> Application.put_env(:mydia, :proxy_getenv, fun)
          :error -> Application.delete_env(:mydia, :proxy_getenv)
        end
      end)

      Application.put_env(:mydia, :proxy_getenv, getenv(%{"HTTPS_PROXY" => "http://injected:1"}))
      assert :ok = Proxy.refresh(schema(%ProxyConfig{}))
      assert Proxy.current().endpoint == "injected:1"
    end

    test "the test environment hides the developer's proxy variables" do
      getenv = Proxy.getenv()

      for var <- ~w(HTTPS_PROXY https_proxy HTTP_PROXY http_proxy NO_PROXY no_proxy
                    MYDIA_PROXY_URL MYDIA_PROXY_BYPASS) do
        assert getenv.(var) == nil
      end

      assert getenv.("PATH") == System.get_env("PATH")
    end
  end

  describe "route/3" do
    setup do
      {:ok, config: build("http://prizrak:7890", @bypass)}
    end

    test "proxied hosts", %{config: c} do
      for host <- [
            "tracker.example.com",
            "nas.local",
            "notexample.org",
            "198.51.101.1",
            "93.184.216.34"
          ] do
        assert {:proxy, opts} = Proxy.route(host, :other, c), host
        assert opts[:proxy] == {:http, "prizrak", 7890, []}
      end
    end

    test "direct hosts", %{config: c} do
      for host <- [
            "localhost",
            "jellyfin",
            "JELLYFIN.",
            "192.168.1.5",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "::1",
            "[fd12::1]",
            "example.org",
            "www.EXAMPLE.org",
            "a.corp.test",
            "corp.test",
            "203.0.113.7",
            "198.51.100.42",
            nil
          ] do
        assert Proxy.route(host, :other, c) == :direct, inspect(host)
      end
    end

    test "nil config is always direct" do
      assert Proxy.route("tracker.example.com", :other, nil) == :direct
    end

    test "wildcard bypass is always direct" do
      c = build("http://prizrak:7890", "*")
      assert Proxy.route("tracker.example.com", :other, c) == :direct
    end

    test "proxy_headers included only when present" do
      {:proxy, opts} = Proxy.route("tracker.example.com", :other, build("http://u:p@h:1"))
      assert [{"proxy-authorization", _}] = opts[:proxy_headers]

      {:proxy, opts} = Proxy.route("tracker.example.com", :other, build("http://h:1"))
      refute Keyword.has_key?(opts, :proxy_headers)
    end
  end

  describe "route/3 by category" do
    @vpn_headers [{"proxy-authorization", "Basic " <> Base.encode64("mydia:pw")}]

    setup do
      on_exit(fn ->
        Mydia.Vpn.put_proxy_ready(false)
        Mydia.Vpn.put_proxy_headers([])
      end)
    end

    defp vpn_ready(ready?), do: Mydia.Vpn.put_proxy_ready(ready?)

    defp vpn_config(attrs \\ %{}, vpn_enabled \\ true) do
      schema = %Mydia.Config.Schema{
        proxy: struct(%ProxyConfig{target: :vpn}, attrs),
        vpn: %Mydia.Config.Schema.Vpn{enabled: vpn_enabled}
      }

      {:ok, config} = Proxy.effective(schema, getenv(%{}))
      config
    end

    test ":direct is always direct, even for the VPN target when it is down" do
      vpn_ready(false)
      assert Proxy.route("idx.example", :direct, build("http://h:1")) == :direct
      assert Proxy.route("idx.example", :direct, vpn_config()) == :direct
    end

    test "a category that is switched off goes direct" do
      {:ok, c} =
        Proxy.effective(%ProxyConfig{url: "http://h:1", indexers: false}, getenv(%{}))

      assert Proxy.route("idx.example", :indexers, c) == :direct
      assert {:proxy, _} = Proxy.route("idx.example", :metadata, c)
      assert {:proxy, _} = Proxy.route("idx.example", :other, c)

      vpn_ready(false)
      assert Proxy.route("idx.example", :indexers, vpn_config(%{indexers: false})) == :direct
    end

    test "a bypassed host goes direct, even for the VPN target when it is down" do
      vpn_ready(false)
      c = vpn_config(%{bypass: ".corp.test"})

      for host <- ["a.corp.test", "localhost", "192.168.1.5", nil] do
        assert Proxy.route(host, :indexers, c) == :direct, inspect(host)
      end
    end

    test "the VPN target fails closed while the VPN is down" do
      vpn_ready(false)

      assert {:error, %Proxy.VpnUnavailableError{reason: :vpn_down}} =
               Proxy.route("idx.example", :indexers, vpn_config())
    end

    test "the VPN target is not ready until the gate says so" do
      Mydia.Vpn.put_proxy_ready(false)

      assert {:error, %Proxy.VpnUnavailableError{reason: :vpn_down}} =
               Proxy.route("idx.example", :indexers, vpn_config())
    end

    # A refusal carries the VPN's own reason, read from its status.
    defp vpn_status(parts) do
      start_supervised!(
        {Mydia.Vpn.Status,
         name: Mydia.Vpn.Status, topic: "vpn:status:test:#{System.unique_integer([:positive])}"}
      )

      Mydia.Vpn.Status.merge(parts)
    end

    @up {:up, %{provider: "p", public_ip: "203.0.113.9", tunnel_ip: "10.2.0.2"}}

    test "a failed proxy leak check refuses with that reason" do
      vpn_ready(false)
      vpn_status(%{vpn: @up, leak: %{torrent: :ok, proxy: {:error, :proxy_leak_detected}}})

      assert {:error, %Proxy.VpnUnavailableError{reason: :proxy_leak_detected} = e} =
               Proxy.route("idx.example", :indexers, vpn_config())

      copy = "Proxy leak check failed; requests that use the built-in VPN are refused"
      assert Exception.message(e) == copy
      assert Proxy.describe_error(e, "idx.example") == copy
    end

    test "a tunnel still connecting refuses as connecting" do
      vpn_ready(false)
      vpn_status(%{vpn: :connecting})

      assert {:error, %Proxy.VpnUnavailableError{reason: :vpn_connecting} = e} =
               Proxy.route("idx.example", :indexers, vpn_config())

      assert Exception.message(e) == "Built-in VPN is connecting"
    end

    test "an up tunnel whose proxy side is still being checked refuses as connecting" do
      vpn_ready(false)
      vpn_status(%{vpn: @up, leak: %{torrent: :pending, proxy: :pending}})

      assert {:error, %Proxy.VpnUnavailableError{reason: :vpn_connecting}} =
               Proxy.route("idx.example", :indexers, vpn_config())
    end

    test "a down tunnel refuses with the tunnel's reason" do
      vpn_ready(false)
      vpn_status(%{vpn: {:down, :missing_tun}})

      assert {:error, %Proxy.VpnUnavailableError{reason: :missing_tun} = e} =
               Proxy.route("idx.example", :indexers, vpn_config())

      assert Exception.message(e) =~ "/dev/net/tun"
    end

    test "no VPN status at all refuses as down" do
      vpn_ready(false)
      refute Process.whereis(Mydia.Vpn.Status)

      assert {:error, %Proxy.VpnUnavailableError{reason: :vpn_down}} =
               Proxy.route("idx.example", :indexers, vpn_config())
    end

    test "the VPN target proxies through gluetun once ready, with its credentials" do
      vpn_ready(true)
      Mydia.Vpn.put_proxy_headers(@vpn_headers)

      assert {:proxy, [proxy: {:http, "127.0.0.1", 47801, []}, proxy_headers: @vpn_headers]} =
               Proxy.route("idx.example", :indexers, vpn_config())
    end

    # The gate publishes the credentials before readiness; a ready proxy with
    # none would only get 407s, so it counts as not ready.
    test "the VPN target without proxy credentials fails closed even when ready" do
      vpn_ready(true)
      Mydia.Vpn.put_proxy_headers([])

      assert {:error, %Proxy.VpnUnavailableError{reason: :vpn_unreachable}} =
               Proxy.route("idx.example", :indexers, vpn_config())
    end

    test "the VPN target without a VPN fails closed whatever the readiness" do
      for ready? <- [true, false] do
        vpn_ready(ready?)

        assert {:error, %Proxy.VpnUnavailableError{reason: :vpn_target_without_vpn}} =
                 Proxy.route("idx.example", :metadata, vpn_config(%{}, false))
      end
    end
  end

  describe "VpnUnavailableError" do
    test "message/1 explains each reason, VPN reasons with the VPN's copy" do
      assert Exception.message(%Proxy.VpnUnavailableError{reason: :vpn_down}) ==
               "Built-in VPN is not connected"

      assert Exception.message(%Proxy.VpnUnavailableError{reason: :vpn_target_without_vpn}) ==
               "Proxy target is the built-in VPN but the VPN is not configured"

      assert Exception.message(%Proxy.VpnUnavailableError{reason: :leak_check}) ==
               "Built-in VPN is not ready: :leak_check"

      assert Exception.message(%Proxy.VpnUnavailableError{reason: :vpn_connecting}) ==
               "Built-in VPN is connecting"

      assert Exception.message(%Proxy.VpnUnavailableError{reason: :proxy_leak_detected}) ==
               "Proxy leak check failed; requests that use the built-in VPN are refused"

      assert Exception.message(%Proxy.VpnUnavailableError{
               reason: {:proxy_leak_check_unreachable, "econnrefused"}
             }) =~ "econnrefused"
    end

    test "describe_error/3 uses the same copy, whatever the config" do
      e = %Proxy.VpnUnavailableError{reason: :vpn_down}

      assert Proxy.describe_error(e, "idx.example") =~ "Built-in VPN is not connected"
      assert Proxy.describe_error(e, "idx.example", nil) == "Built-in VPN is not connected"

      assert Proxy.describe_error(
               %Proxy.VpnUnavailableError{reason: :vpn_target_without_vpn},
               "idx.example",
               build("http://h:1")
             ) == "Proxy target is the built-in VPN but the VPN is not configured"
    end
  end

  describe "put_config/1 and current/0" do
    test "round trip" do
      assert Proxy.current() == nil
      c = build("http://h:1")
      assert :ok = Proxy.put_config(c)
      assert Proxy.current() == c
    end
  end

  describe "describe_error/2,3" do
    setup do
      {:ok, config: build("http://prizrak:7890")}
    end

    test "407 and other statuses, for both exception types", %{config: c} do
      for mod <- [Req.HTTPError, Mint.HTTPError] do
        e407 = struct(mod, reason: {:proxy, {:unexpected_status, 407}})
        e502 = struct(mod, reason: {:proxy, {:unexpected_status, 502}})

        assert Proxy.describe_error(e407, "tracker.example.com", c) ==
                 "proxy prizrak:7890 requires authentication"

        assert Proxy.describe_error(e502, "tracker.example.com", c) ==
                 "proxy prizrak:7890 refused the tunnel (HTTP 502)"

        assert Proxy.describe_error(e407, "jellyfin", c) == nil
      end
    end

    test "transport errors", %{config: c} do
      e = %Req.TransportError{reason: :econnrefused}

      assert Proxy.describe_error(e, "tracker.example.com", c) ==
               "connection through proxy prizrak:7890 failed: econnrefused"

      assert Proxy.describe_error(e, "localhost", c) == nil
    end

    test "nil config and unrelated exceptions give nil" do
      e = %Req.TransportError{reason: :econnrefused}
      assert Proxy.describe_error(e, "tracker.example.com", nil) == nil

      assert Proxy.describe_error(
               %RuntimeError{message: "x"},
               "tracker.example.com",
               build("http://h:1")
             ) == nil
    end

    test "2-arity uses the current config", %{config: c} do
      e = %Req.TransportError{reason: :econnrefused}
      assert Proxy.describe_error(e, "tracker.example.com") == nil
      Proxy.put_config(c)

      assert Proxy.describe_error(e, "tracker.example.com") ==
               "connection through proxy prizrak:7890 failed: econnrefused"
    end
  end

  describe "test_connection/1" do
    alias Mydia.Test.ConnectProxy

    defp use_proxy(port, userinfo \\ "") do
      config = build("http://#{userinfo}127.0.0.1:#{port}")
      Proxy.put_config(config)
      config
    end

    test "without a proxy it says so" do
      Proxy.put_config(nil)

      assert Proxy.test_connection("http://tracker.example.test/health") ==
               {:error, "No proxy is configured"}
    end

    test "the VPN target is checked on the config it would send through, never sent unready" do
      {:ok, proxy} = ConnectProxy.start(respond: :forward)
      vpn_ready(false)
      # Points the VPN target at the recording proxy, so a request that got
      # through would show up in its log.
      Proxy.put_config(%{vpn_config() | proxy: {:http, "127.0.0.1", proxy.port, []}})

      assert Proxy.test_connection("http://tracker.example.test/health") ==
               {:error, "Built-in VPN is not connected"}

      assert ConnectProxy.requests(proxy.log) == []
    end

    test "the VPN target without a VPN is refused with the request-side message" do
      Proxy.put_config(vpn_config(%{}, false))

      assert Proxy.test_connection("http://tracker.example.test/health") ==
               {:error, "Proxy target is the built-in VPN but the VPN is not configured"}
    end

    test "reports the status and latency through the proxy" do
      bypass = Bypass.open()
      Bypass.expect_once(bypass, "GET", "/health", &Plug.Conn.resp(&1, 200, "ok"))
      {:ok, proxy} = ConnectProxy.start(respond: :forward)
      use_proxy(proxy.port)

      assert {:ok, %TestResult{status: 200, ms: ms}} =
               Proxy.test_connection("http://tracker.example.test:#{bypass.port}/health")

      assert is_integer(ms) and ms >= 0
      assert [_ | _] = ConnectProxy.requests(proxy.log)
    end

    test "forces the proxy even for a host routing would send direct" do
      bypass = Bypass.open()
      Bypass.expect_once(bypass, "GET", "/health", &Plug.Conn.resp(&1, 200, "ok"))
      {:ok, proxy} = ConnectProxy.start(respond: :forward)
      use_proxy(proxy.port)

      assert {:ok, %{status: 200}} =
               Proxy.test_connection("http://localhost:#{bypass.port}/health")

      assert [_ | _] = ConnectProxy.requests(proxy.log)
    end

    test "a 407 tunnel answer is described without credentials" do
      {:ok, proxy} = ConnectProxy.start(respond: {:status, 407})
      use_proxy(proxy.port, "user:hunter2@")

      assert {:error, message} = Proxy.test_connection("https://tracker.example.test/health")
      assert message == "proxy 127.0.0.1:#{proxy.port} requires authentication"
      refute message =~ "hunter2"
    end

    test "a 407 answer to a plain-http request is described the same way" do
      {:ok, proxy} = ConnectProxy.start(respond: {:status, 407})
      use_proxy(proxy.port)

      assert Proxy.test_connection("http://tracker.example.test/health") ==
               {:error, "proxy 127.0.0.1:#{proxy.port} requires authentication"}
    end

    # The listener never accepts, so the kernel completes the TCP handshake and
    # the CONNECT request sits unanswered. Mint's own tunnel timeout is 30s.
    test "an unresponsive proxy fails within the test's timeout" do
      {:ok, socket} = :gen_tcp.listen(0, [:binary, active: false])
      on_exit(fn -> :gen_tcp.close(socket) end)
      {:ok, port} = :inet.port(socket)
      use_proxy(port)

      task = Task.async(fn -> Proxy.test_connection("https://tracker.example.test/health") end)

      assert {:ok, {:error, message}} = Task.yield(task, 8_000) || Task.shutdown(task)
      assert message == "proxy 127.0.0.1:#{port} did not answer"
    end

    test "a refused proxy port is described" do
      {:ok, socket} = :gen_tcp.listen(0, [:binary, active: false])
      {:ok, port} = :inet.port(socket)
      :gen_tcp.close(socket)
      use_proxy(port)

      assert Proxy.test_connection("http://tracker.example.test/health") ==
               {:error, "connection through proxy 127.0.0.1:#{port} failed: econnrefused"}
    end
  end
end
