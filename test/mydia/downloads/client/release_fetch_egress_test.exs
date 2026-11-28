defmodule Mydia.Downloads.Client.ReleaseFetchEgressTest do
  # A release URL (.nzb, .torrent) comes from an indexer, so fetching it counts
  # as :indexers traffic and follows the indexers proxy setting, even though the
  # rest of each download client talks to a user-run server directly. The proxy
  # config is global, hence async: false.
  use ExUnit.Case, async: false

  alias Mydia.Config.Schema.Proxy, as: ProxyConfig
  alias Mydia.Downloads.Client.{Blackhole, Nzbget}
  alias Mydia.Net.Proxy
  alias Mydia.Test.ConnectProxy

  @torrent "d4:infod4:name4:test12:piece lengthi16384e6:pieces0:ee"

  setup do
    previous = Proxy.current()
    on_exit(fn -> Proxy.put_config(previous) end)

    {:ok, proxy} = ConnectProxy.start(respond: :forward)

    {:ok, config} =
      Proxy.effective(%ProxyConfig{url: "http://127.0.0.1:#{proxy.port}"}, fn _ -> nil end)

    Proxy.put_config(config)
    {:ok, proxy: proxy, bypass: Bypass.open()}
  end

  defp release_requests(proxy), do: ConnectProxy.requests(proxy.log)

  test "Nzbget fetches the NZB release URL as :indexers", %{proxy: proxy, bypass: bypass} do
    Bypass.stub(bypass, "GET", "/r.nzb", &Plug.Conn.resp(&1, 200, "<nzb/>"))

    config = %{
      type: :nzbget,
      host: "localhost",
      port: 1,
      username: "u",
      password: "p",
      use_ssl: false,
      url_base: nil,
      options: %{connect_timeout: 100}
    }

    Nzbget.add_torrent(config, {:url, "http://tracker.example.test:#{bypass.port}/r.nzb"})

    assert Enum.any?(release_requests(proxy), &(&1 =~ "/r.nzb"))
  end

  @tag :tmp_dir
  test "Blackhole re-downloads the torrent URL as :indexers too", %{
    proxy: proxy,
    bypass: bypass,
    tmp_dir: tmp_dir
  } do
    # `connection: close` keeps the proxy from seeing both fetches on one
    # pooled connection, which it logs once.
    Bypass.stub(bypass, "GET", "/r.torrent", fn conn ->
      conn |> Plug.Conn.put_resp_header("connection", "close") |> Plug.Conn.resp(200, @torrent)
    end)

    config = %{
      connection_settings: %{
        "watch_folder" => Path.join(tmp_dir, "watch"),
        "completed_folder" => Path.join(tmp_dir, "done")
      }
    }

    File.mkdir_p!(Path.join(tmp_dir, "watch"))
    File.mkdir_p!(Path.join(tmp_dir, "done"))

    assert {:ok, _hash} =
             Blackhole.add_torrent(
               config,
               {:url, "http://tracker.example.test:#{bypass.port}/r.torrent"}
             )

    # One fetch for the info hash (TorrentHash) and one for the file contents.
    assert Enum.count(release_requests(proxy), &(&1 =~ "/r.torrent")) == 2
  end
end
