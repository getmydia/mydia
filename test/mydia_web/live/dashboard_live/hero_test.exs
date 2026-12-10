defmodule MydiaWeb.DashboardLive.HeroTest do
  @moduledoc """
  The trending hero: two carousels (movies, TV) built from the trending lists
  the rails already fetch, keeping only items that have a backdrop.
  """

  # async: false - the trending and genre caches are global ETS, and the
  # Postgres non-shared sandbox hides fixture rows from the LiveView process.
  use MydiaWeb.ConnCase, async: false

  import Phoenix.LiveViewTest
  import Mydia.AccountsFixtures
  import Mydia.MetadataCacheHelpers
  import MydiaWeb.AuthHelpers

  alias Mydia.Accounts
  alias MydiaWeb.DashboardLive.Hero

  defp movie(attrs) do
    Map.merge(
      %{
        "id" => unique_provider_id(),
        "title" => "Lantern Harbor",
        "release_date" => "2026-03-01",
        "poster_path" => "/poster.jpg",
        "backdrop_path" => "/backdrop.jpg",
        "genre_ids" => [28],
        "vote_average" => 7.4
      },
      attrs
    )
  end

  defp show(attrs) do
    Map.merge(
      %{
        "id" => unique_provider_id(),
        "name" => "The Copper Orchard",
        "first_air_date" => "2025-09-12",
        "poster_path" => "/poster.jpg",
        "backdrop_path" => "/backdrop.jpg",
        "genre_ids" => [18],
        "vote_average" => 8.1
      },
      attrs
    )
  end

  defp ids(view, selector) do
    view
    |> render()
    |> LazyHTML.from_fragment()
    |> LazyHTML.query(selector)
    |> LazyHTML.attribute("id")
  end

  setup do
    warm_genre_cache(:movie, [%{"id" => 28, "name" => "Action"}])
    warm_genre_cache(:tv_show, [%{"id" => 18, "name" => "Drama"}])
    :ok
  end

  describe "default layout" do
    setup %{conn: conn} do
      movies =
        for n <- 1..7, do: movie(%{"title" => "Lantern Harbor #{n}"})

      no_backdrop = movie(%{"title" => "Paper Lighthouse", "backdrop_path" => nil})
      warm_trending_cache(:movie, [no_backdrop | movies])
      warm_trending_cache(:tv_show, [show(%{})])

      %{conn: log_in_user(conn, user_fixture()), movies: movies, no_backdrop: no_backdrop}
    end

    test "renders both carousels with at most five slides that have a backdrop", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/")

      assert has_element?(view, "#hero-widget")
      assert has_element?(view, "#hero-movie")
      assert has_element?(view, "#hero-tv")

      movie_slides = ids(view, "[id^=hero-movie-slide-]")
      assert length(movie_slides) == 5
      refute "hero-movie-slide-#{ctx.no_backdrop["id"]}" in movie_slides

      assert length(ids(view, "[id^=hero-tv-slide-]")) == 1
    end

    test "only the first slide is visible before the carousel hook runs", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/")

      [first | _] = ctx.movies
      refute has_element?(view, "#hero-movie-slide-#{first["id"]}.hidden")
      second = Enum.at(ctx.movies, 1)
      assert has_element?(view, "#hero-movie-slide-#{second["id"]}.hidden")
    end

    test "each carousel has a pause control and announces no automatic change", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/")

      assert has_element?(view, "#hero-movie[aria-live=off]")
      assert has_element?(view, "#hero-movie-pause[data-hero-pause][aria-pressed=false]")

      # One TV slide never rotates, so there is nothing to pause.
      refute has_element?(view, "#hero-tv-pause")
    end

    test "shows the genre names, year and rating", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/")
      render_async(view)

      [first | _] = ctx.movies
      slide = "#hero-movie-slide-#{first["id"]}"

      assert has_element?(view, slide, "Lantern Harbor 1")
      assert has_element?(view, slide, "2026")
      assert has_element?(view, slide, "Action")
      assert has_element?(view, "#{slide} [data-role=hero-rating]", "7.4")
    end

    test "Details opens the detail modal", ctx do
      [first | _] = ctx.movies
      # The modal fetches full details (credits, videos and more), which is a
      # different request from the one warm_movie_details_cache/1 answers.
      stub_detail_videos(first["id"], :movie, [])
      {:ok, view, _html} = live(ctx.conn, ~p"/")

      view |> element("#hero-movie-details-#{first["id"]}") |> render_click()

      assert has_element?(view, "#trending-detail-modal[open]")
    end

    test "an unowned item offers Add for a regular user", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/")

      [first | _] = ctx.movies
      assert has_element?(view, "#hero-movie-add-#{first["id"]}", "Add")
    end
  end

  describe "trending rails beside the hero" do
    setup %{conn: conn} do
      movies = for n <- 1..8, do: movie(%{"title" => "Lantern Harbor #{n}"})
      warm_trending_cache(:movie, movies)
      warm_trending_cache(:tv_show, [])
      %{conn: conn, movies: movies}
    end

    test "draw landscape cards and skip the titles in the hero", ctx do
      {:ok, view, _html} = live(log_in_user(ctx.conn, user_fixture()), ~p"/")

      assert has_element?(view, "#trending-movies-rail [data-backdrop-card] .aspect-video")

      hero = ids(view, "[id^=hero-movie-slide-]")
      assert length(hero) == 5

      for slide <- hero do
        id = String.replace_prefix(slide, "hero-movie-slide-", "")
        refute has_element?(view, "#trending-movies-rail-item-#{id}")
      end

      [sixth | _] = Enum.drop(ctx.movies, 5)
      assert has_element?(view, "#trending-movies-rail-item-#{sixth["id"]}")
    end

    test "start from the first title when the hero is hidden", ctx do
      user = user_fixture()
      {:ok, _} = Accounts.put_home_widgets(user, ["trending_movies"])
      {:ok, view, _html} = live(log_in_user(ctx.conn, user), ~p"/")

      [first | _] = ctx.movies
      assert has_element?(view, "#trending-movies-rail-item-#{first["id"]}")
    end
  end

  test "a slide with no year, genres or rating renders cleanly", %{conn: conn} do
    bare =
      movie(%{
        "title" => "Quiet Meridian",
        "release_date" => nil,
        "genre_ids" => [],
        "vote_average" => nil
      })

    warm_trending_cache(:movie, [bare])
    warm_trending_cache(:tv_show, [])

    {:ok, view, _html} = live(log_in_user(conn, user_fixture()), ~p"/")

    slide = "#hero-movie-slide-#{bare["id"]}"
    assert has_element?(view, slide, "Quiet Meridian")
    refute view |> element(slide) |> render() =~ "nil"
    refute has_element?(view, "#{slide} [data-role=hero-rating]")
    refute has_element?(view, "#{slide} [data-role=hero-meta]")
  end

  test "without TV slides the movie carousel spans the full width", %{conn: conn} do
    warm_trending_cache(:movie, [movie(%{})])
    warm_trending_cache(:tv_show, [])

    {:ok, view, _html} = live(log_in_user(conn, user_fixture()), ~p"/")

    refute has_element?(view, "#hero-tv")
    assert has_element?(view, "#hero-movie.lg\\:col-span-2")
  end

  test "renders nothing when neither list has a backdrop", %{conn: conn} do
    warm_trending_cache(:movie, [movie(%{"backdrop_path" => nil})])
    warm_trending_cache(:tv_show, [])

    {:ok, view, _html} = live(log_in_user(conn, user_fixture()), ~p"/")

    refute has_element?(view, "#hero-widget")
  end

  test "a guest sees Request instead of Add", %{conn: conn} do
    item = movie(%{})
    warm_trending_cache(:movie, [item])
    warm_trending_cache(:tv_show, [])

    {:ok, view, _html} = live(log_in_user(conn, user_fixture(%{role: "guest"})), ~p"/")

    assert has_element?(view, "#hero-movie-request-#{item["id"]}", "Request")
    refute has_element?(view, "#hero-movie-add-#{item["id"]}")
  end

  test "turning the hero on after the lists loaded still shows genres", %{conn: conn} do
    item = movie(%{})
    warm_trending_cache(:movie, [item])
    warm_trending_cache(:tv_show, [])

    user = user_fixture()
    {:ok, _} = Accounts.put_home_widgets(user, ["trending_movies"])
    {:ok, view, _html} = live(log_in_user(conn, user), ~p"/")

    render_hook(view, "toggle_home_widget", %{"key" => "hero"})
    render_async(view)

    slide = "#hero-movie-slide-#{item["id"]}"
    assert has_element?(view, "#{slide} [data-role=hero-meta]", "Action")
  end

  test "a slow genre lookup does not hold back the trending lists", %{conn: conn} do
    item = movie(%{})
    warm_trending_cache(:movie, [item])
    warm_trending_cache(:tv_show, [])

    # Cold genre cache, answered by a relay that takes a second.
    Mydia.Metadata.Cache.delete("genres:movie")
    bypass = Bypass.open()
    previous = Application.get_env(:mydia, :metadata_relay_url)
    Application.put_env(:mydia, :metadata_relay_url, "http://localhost:#{bypass.port}")

    on_exit(fn ->
      Mydia.Metadata.Cache.delete("genres:movie")

      if previous,
        do: Application.put_env(:mydia, :metadata_relay_url, previous),
        else: Application.delete_env(:mydia, :metadata_relay_url)
    end)

    Bypass.stub(bypass, "GET", "/tmdb/genre/movie", fn conn ->
      Process.sleep(1_000)

      conn
      |> Plug.Conn.put_resp_content_type("application/json")
      |> Plug.Conn.resp(200, Jason.encode!(%{"genres" => [%{"id" => 28, "name" => "Action"}]}))
    end)

    {:ok, view, _html} = live(log_in_user(conn, user_fixture()), ~p"/")
    {micros, _} = :timer.tc(fn -> render(view) end)

    assert micros < 500_000
    assert has_element?(view, "#hero-movie-slide-#{item["id"]}")

    render_async(view, 3_000)
    assert has_element?(view, "#hero-movie-slide-#{item["id"]} [data-role=hero-meta]", "Action")
  end

  test "a layout without the hero renders no hero", %{conn: conn} do
    warm_trending_cache(:movie, [movie(%{})])
    warm_trending_cache(:tv_show, [])

    user = user_fixture()
    {:ok, _} = Accounts.put_home_widgets(user, ["trending_movies"])

    {:ok, view, _html} = live(log_in_user(conn, user), ~p"/")

    refute has_element?(view, "#hero-widget")
    assert has_element?(view, "#trending-movies-widget")
  end

  describe "Hero.request_trending/2" do
    test "asks for each list at most once per mount" do
      socket = %Phoenix.LiveView.Socket{
        assigns: %{__changed__: %{}, trending_requested: MapSet.new()}
      }

      socket = socket |> Hero.request_trending(:movie) |> Hero.request_trending(:movie)

      assert_received :load_trending_movies
      refute_received :load_trending_movies
      assert socket.assigns.trending_movies_loading

      Hero.request_trending(socket, :tv_show)
      assert_received :load_trending_tv
    end
  end

  describe "Hero.slides/1" do
    test "keeps order and drops items without a backdrop" do
      items = [
        %{provider_id: "1", backdrop_path: "/a.jpg"},
        %{provider_id: "2", backdrop_path: nil},
        %{provider_id: "3", backdrop_path: ""},
        %{provider_id: "4", backdrop_path: "/b.jpg"}
      ]

      assert Enum.map(Hero.slides(items), & &1.provider_id) == ["1", "4"]
    end
  end
end
