defmodule MydiaWeb.DashboardLive.StatTilesTest do
  @moduledoc """
  The Storage tile is the reason this file exists. Its destination is
  admin-only, and the stat row renders for every role, so a regression that
  links it unconditionally hands a guest a link into a 403.
  """

  # async: false - the Postgres non-shared sandbox hides these rows from the
  # LiveView mount process otherwise.
  use MydiaWeb.ConnCase, async: false

  import Phoenix.LiveViewTest
  import Mydia.AccountsFixtures
  import Mydia.MetadataCacheHelpers
  import MydiaWeb.AuthHelpers

  setup do
    # Every test here mounts "/", and DashboardLive.Index unconditionally
    # loads both trending rails on connected mount (#530).
    warm_trending_cache(:movie, [])
    warm_trending_cache(:tv_show, [])
    :ok
  end

  test "the library and downloads tiles link for a regular user", %{conn: conn} do
    conn = log_in_user(conn, user_fixture())

    {:ok, view, _html} = live(conn, ~p"/")

    assert has_element?(view, ~s(#stat-tile-movies[href="/movies"]))
    assert has_element?(view, ~s(#stat-tile-tv-shows[href="/tv"]))
    assert has_element?(view, ~s(#stat-tile-downloads[href="/downloads"]))
  end

  test "the storage tile links to library paths for an admin", %{conn: conn} do
    conn = log_in_user(conn, admin_user_fixture())

    {:ok, view, _html} = live(conn, ~p"/")

    assert has_element?(
             view,
             ~s(#stat-tile-storage[href="/admin/library-paths"])
           )
  end

  test "the storage tile is not a link for a regular user", %{conn: conn} do
    conn = log_in_user(conn, user_fixture())

    {:ok, view, _html} = live(conn, ~p"/")

    assert has_element?(view, "#stat-tile-storage")
    refute has_element?(view, "#stat-tile-storage[href]")
  end

  describe "tile detail" do
    import Mydia.MediaFixtures
    import Mydia.SettingsFixtures

    defp stub_capacity(result) do
      previous = Application.get_env(:mydia, :storage_stat_fun)
      Application.put_env(:mydia, :storage_stat_fun, fn _path -> result end)

      on_exit(fn ->
        if previous,
          do: Application.put_env(:mydia, :storage_stat_fun, previous),
          else: Application.delete_env(:mydia, :storage_stat_fun)
      end)
    end

    test "the movies tile counts this week's additions", %{conn: conn} do
      media_item_fixture(%{type: "movie", title: "Lantern Harbor"})
      media_item_fixture(%{type: "movie", title: "The Copper Orchard"})
      stub_capacity({:error, :df_unavailable})
      conn = log_in_user(conn, admin_user_fixture())

      {:ok, view, _html} = live(conn, ~p"/")

      assert view |> element("#stat-tile-movies") |> render() =~ "2 added this week"
    end

    test "the movies tile falls back to its caption with nothing new", %{conn: conn} do
      stub_capacity({:error, :df_unavailable})
      conn = log_in_user(conn, admin_user_fixture())

      {:ok, view, _html} = live(conn, ~p"/")

      assert view |> element("#stat-tile-movies") |> render() =~ "Total movies"
    end

    test "the TV tile shows the downloaded episode count", %{conn: conn} do
      stub_capacity({:error, :df_unavailable})
      conn = log_in_user(conn, admin_user_fixture())

      {:ok, view, _html} = live(conn, ~p"/")

      assert view |> element("#stat-tile-tv-shows") |> render() =~ "0 episodes"
    end

    test "the storage bar shows usage by type and Free when capacity is known", %{conn: conn} do
      path = library_path_fixture(%{type: "movies"})
      media_file_fixture(%{library_path_id: path.id, size: 400})

      stub_capacity({:ok, %{source: "/dev/sda1", mount: "/", total: 1000, free: 500}})
      conn = log_in_user(conn, admin_user_fixture())

      {:ok, view, _html} = live(conn, ~p"/")
      render_async(view)

      assert has_element?(view, "#storage-bar #storage-bar-movies")
      assert has_element?(view, "#storage-bar #storage-bar-free")
      assert view |> element("#stat-tile-storage") |> render() =~ "(50%)"
    end

    test "the storage bar has no Free segment when capacity is unknown", %{conn: conn} do
      path = library_path_fixture(%{type: "movies"})
      media_file_fixture(%{library_path_id: path.id, size: 400})

      stub_capacity({:error, {:df_failed, 1, "gone"}})
      conn = log_in_user(conn, admin_user_fixture())

      {:ok, view, _html} = live(conn, ~p"/")
      render_async(view)

      assert has_element?(view, "#storage-bar #storage-bar-movies")
      refute has_element?(view, "#storage-bar-free")
    end
  end

  describe "downloads tile" do
    import Mydia.DownloadsFixtures

    alias Mydia.Downloads.ClientStatusCache
    alias Mydia.Downloads.Structs.DownloadStatus

    defp cache_torrent!(client, id, speed, downloaded, size) do
      status = %DownloadStatus{
        id: id,
        name: "Lantern Harbor",
        state: :downloading,
        progress: downloaded / size * 100,
        download_speed: speed,
        downloaded: downloaded,
        size: size
      }

      ClientStatusCache.put(client, %{id => status})
      on_exit(fn -> :ets.delete(:download_client_status_cache, client) end)
    end

    test "shows the count, speed and progress of active downloads", %{conn: conn} do
      client = "tile-client-#{System.unique_integer([:positive])}"
      download_fixture(%{download_client: client, download_client_id: "t1"})
      cache_torrent!(client, "t1", 2_097_152, 50, 100)
      conn = log_in_user(conn, admin_user_fixture())

      {:ok, view, _html} = live(conn, ~p"/")
      tile = view |> element("#stat-tile-downloads") |> render()

      assert tile =~ "1 downloading"
      assert tile =~ "2.0 MB/s"
      assert has_element?(view, "#stat-tile-downloads progress#downloads-progress[value='50']")
    end

    test "says nothing is downloading when idle", %{conn: conn} do
      conn = log_in_user(conn, admin_user_fixture())

      {:ok, view, _html} = live(conn, ~p"/")

      assert view |> element("#stat-tile-downloads") |> render() =~ "Nothing downloading"
      refute has_element?(view, "#downloads-progress")
    end

    test "a refresh picks up new activity", %{conn: conn} do
      conn = log_in_user(conn, admin_user_fixture())
      {:ok, view, _html} = live(conn, ~p"/")

      client = "tile-client-#{System.unique_integer([:positive])}"
      download_fixture(%{download_client: client, download_client_id: "t2"})
      cache_torrent!(client, "t2", 1_048_576, 10, 100)

      send(view.pid, {:download_updated, "t2"})
      send(view.pid, :refresh_download_activity)

      assert view |> element("#stat-tile-downloads") |> render() =~ "1 downloading"
    end
  end

  test "the storage tile is not a link for a guest", %{conn: conn} do
    conn = log_in_user(conn, user_fixture(%{role: "guest"}))

    {:ok, view, _html} = live(conn, ~p"/")

    assert has_element?(view, "#stat-tile-storage")
    refute has_element?(view, "#stat-tile-storage[href]")
  end
end
