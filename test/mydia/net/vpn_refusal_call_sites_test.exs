defmodule Mydia.Net.VpnRefusalCallSitesTest do
  @moduledoc """
  Call sites that turn a refused VPN-target request into an error: each one
  routes as `:indexers` and words the refusal with the exception's message,
  never an inspected struct.

  Only the Indexers category routes through the VPN here, so a request that
  were untagged (`:other`) would go direct and fail on DNS instead of being
  refused.
  """
  # The proxy config is a global persistent_term.
  use ExUnit.Case, async: false

  alias Mydia.Config.Schema.Proxy, as: ProxyConfig
  alias Mydia.Downloads.Client.Debrid
  alias Mydia.Downloads.Client.Error
  alias Mydia.Downloads.TorrentFetch
  alias Mydia.Indexers.Adapter.Jackett
  alias Mydia.Net.Proxy

  @moduletag :capture_log
  @refusal "Built-in VPN is not connected"

  setup do
    previous = Proxy.current()
    prior_relaxed = Application.get_env(:mydia, :debrid_relaxed_url_validation, false)
    Application.put_env(:mydia, :debrid_relaxed_url_validation, true)

    on_exit(fn ->
      Proxy.put_config(previous)
      Application.put_env(:mydia, :debrid_relaxed_url_validation, prior_relaxed)
    end)

    {:ok, config} =
      Proxy.effective(
        %Mydia.Config.Schema{
          proxy: %ProxyConfig{target: :vpn, indexers: true, metadata: false, other: false},
          vpn: %Mydia.Config.Schema.Vpn{enabled: true}
        },
        fn _ -> nil end
      )

    Proxy.put_config(config)
    refute Mydia.Vpn.proxy_ready?()
    :ok
  end

  test "a debrid .torrent URL fetch routes as :indexers and keeps the refusal's message" do
    assert {:error, %Error{} = error} =
             Debrid.add_torrent(
               %{type: :real_debrid, api_key: "k"},
               {:url, "https://tracker.example.test/file.torrent"}
             )

    assert Error.message(error) =~ @refusal
    refute Error.message(error) =~ "VpnUnavailableError"
  end

  test "a torrent download refused by the VPN says why" do
    assert {:error, {:download_failed, message}} =
             TorrentFetch.prepare_torrent_input(
               "https://tracker.example.test/file.torrent",
               nil
             )

    assert message =~ @refusal
    refute message =~ "VpnUnavailableError"
  end

  test "Jackett errors carry the refusal's message" do
    config = %{
      type: :jackett,
      name: "Jackett",
      host: "jackett.example.test",
      port: 9117,
      api_key: "key",
      options: %{}
    }

    for result <- [
          Jackett.test_connection(config),
          Jackett.get_capabilities(config),
          Jackett.search(config, "query")
        ] do
      assert {:error, error} = result
      assert error.message =~ @refusal, inspect(error)
      refute error.message =~ "VpnUnavailableError"
    end
  end
end
