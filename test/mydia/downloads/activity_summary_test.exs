defmodule Mydia.Downloads.ActivitySummaryTest do
  use Mydia.DataCase, async: true

  import Mydia.DownloadsFixtures

  alias Mydia.Downloads
  alias Mydia.Downloads.ActivitySummary
  alias Mydia.Downloads.ClientStatusCache
  alias Mydia.Downloads.Structs.DownloadStatus

  defp client_name, do: "summary-client-#{System.unique_integer([:positive])}"

  defp cache!(client, torrents, fetched_at \\ DateTime.utc_now()) do
    map = Map.new(torrents, &{&1.id, &1})
    ClientStatusCache.put(client, map, fetched_at)
    on_exit(fn -> :ets.delete(:download_client_status_cache, client) end)
  end

  defp torrent(id, speed, downloaded, size) do
    %DownloadStatus{
      id: id,
      name: "Lantern Harbor #{id}",
      state: :downloading,
      progress: downloaded / size * 100,
      download_speed: speed,
      downloaded: downloaded,
      size: size
    }
  end

  test "sums speed and byte-weighted progress over fresh cache entries" do
    client = client_name()
    download_fixture(%{download_client: client, download_client_id: "a"})
    download_fixture(%{download_client: client, download_client_id: "b"})
    cache!(client, [torrent("a", 1_000, 50, 100), torrent("b", 2_000, 150, 300)])

    assert %ActivitySummary{active: 2, speed: 3_000, progress: 0.5} =
             Downloads.activity_summary()
  end

  test "ignores a cache entry older than five minutes" do
    client = client_name()
    download_fixture(%{download_client: client, download_client_id: "a"})
    download_fixture(%{download_client: client, download_client_id: "b"})
    old = DateTime.add(DateTime.utc_now(), -6, :minute)
    cache!(client, [torrent("a", 1_000, 50, 100), torrent("b", 2_000, 150, 300)], old)

    assert %ActivitySummary{active: 2, speed: nil, progress: nil} = Downloads.activity_summary()
  end

  test "counts a download whose client has no cache entry without its speed" do
    cached = client_name()
    download_fixture(%{download_client: cached, download_client_id: "a"})
    download_fixture(%{download_client: client_name(), download_client_id: "x"})
    cache!(cached, [torrent("a", 1_000, 25, 100)])

    assert %ActivitySummary{active: 2, speed: 1_000, progress: 0.25} =
             Downloads.activity_summary()
  end

  test "does not count a download its client reported as failed" do
    download_fixture(%{})
    |> Ecto.Changeset.change(error_message: "Removed from client")
    |> Repo.update!()

    assert %ActivitySummary{active: 0} = Downloads.activity_summary()
  end

  test "weights each download's reported progress by size, not bytes ever transferred" do
    client = client_name()
    download_fixture(%{download_client: client, download_client_id: "a"})

    # A torrent that lost data and re-downloaded it: 125 bytes transferred in
    # total, but the client reports it half done.
    cache!(client, [%{torrent("a", 0, 125, 100) | progress: 50.0}])

    assert %ActivitySummary{progress: 0.5} = Downloads.activity_summary()
  end

  test "does not count completed or removal-requested downloads" do
    now = DateTime.utc_now() |> DateTime.truncate(:second)
    download_fixture(%{completed_at: now})

    download_fixture(%{})
    |> Ecto.Changeset.change(removal_requested_at: now)
    |> Repo.update!()

    assert %ActivitySummary{active: 0, speed: nil, progress: nil} = Downloads.activity_summary()
  end
end
