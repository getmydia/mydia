defmodule Mydia.Subtitles.Provider.VpnRefusalTest do
  # Sets the global proxy config, so it cannot run alongside async tests that
  # make HTTP requests.
  use ExUnit.Case, async: false

  alias Mydia.Config.Schema.Proxy, as: ProxyConfig
  alias Mydia.Net.Proxy
  alias Mydia.Net.Proxy.VpnUnavailableError
  alias Mydia.Subtitles.Provider.Gestdown
  alias Mydia.Subtitles.Provider.SubDL

  @no_env &__MODULE__.no_env/1

  def no_env(_name), do: nil

  # A dotted host, so the request is routed to the VPN target rather than
  # connecting directly as a single-label or loopback name would. The refusal
  # happens before any lookup or connection.
  @base "http://subs.example.test:1"

  setup do
    previous = Proxy.current()
    Mydia.Vpn.put_proxy_ready(false)

    {:ok, config} =
      Proxy.effective(
        %Mydia.Config.Schema{
          proxy: %ProxyConfig{target: :vpn},
          vpn: %Mydia.Config.Schema.Vpn{enabled: true}
        },
        @no_env
      )

    Proxy.put_config(config)
    on_exit(fn -> Proxy.put_config(previous) end)
    :ok
  end

  test "SubDL keeps the VPN refusal instead of flattening it to its reason" do
    config = %{name: "SubDL", type: :subdl, api_key: "k", base_url: @base, download_host: @base}

    assert {:error, {:transport, %VpnUnavailableError{reason: :vpn_down}}} =
             SubDL.search(config, %{languages: "en", tmdb_id: "603", media_type: "movie"})

    assert {:error, {:transport, %VpnUnavailableError{reason: :vpn_down}}} =
             SubDL.download(config, %{file_id: "/subtitle/1-2.zip"})
  end

  test "Gestdown keeps the VPN refusal instead of flattening it to its reason" do
    config = %{name: "Gestdown", type: :gestdown, base_url: @base}

    assert {:error, {:transport, %VpnUnavailableError{reason: :vpn_down}}} =
             Gestdown.download(config, %{file_id: "bf58c008-464e-4082-9293-8b9fd0894859"})
  end

  test "Gestdown passes on a VPN refusal from a language search instead of no results" do
    bypass = Bypass.open()
    {:ok, proxy} = Mydia.Test.ConnectProxy.start(respond: :forward)
    # The VPN target goes through the recording proxy to Bypass while ready.
    Proxy.put_config(%{Proxy.current() | proxy: {:http, "127.0.0.1", proxy.port, []}})
    Mydia.Vpn.put_proxy_ready(true)
    Mydia.Vpn.put_proxy_headers([{"proxy-authorization", "Basic bXlkaWE6cHc="}])

    on_exit(fn ->
      Mydia.Vpn.put_proxy_ready(false)
      Mydia.Vpn.put_proxy_headers([])
    end)

    # The tunnel drops right after the show lookup.
    Bypass.expect_once(bypass, "GET", "/shows/external/tvdb/81189", fn conn ->
      Mydia.Vpn.put_proxy_ready(false)

      conn
      |> Plug.Conn.put_resp_content_type("application/json")
      |> Plug.Conn.resp(200, ~s({"shows": [{"id": "show-1"}]}))
    end)

    config = %{
      name: "Gestdown",
      type: :gestdown,
      base_url: "http://subs.example.test:#{bypass.port}"
    }

    params = %{languages: "en", tvdb_id: "81189", season_number: 1, episode_number: 1}

    assert {:error, {:transport, %VpnUnavailableError{}}} = Gestdown.search(config, params)
  end
end
