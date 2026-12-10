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

  test "the storage tile is not a link for a guest", %{conn: conn} do
    conn = log_in_user(conn, user_fixture(%{role: "guest"}))

    {:ok, view, _html} = live(conn, ~p"/")

    assert has_element?(view, "#stat-tile-storage")
    refute has_element?(view, "#stat-tile-storage[href]")
  end
end
