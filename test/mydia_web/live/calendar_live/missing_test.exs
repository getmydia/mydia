defmodule MydiaWeb.CalendarLive.MissingTest do
  use MydiaWeb.ConnCase, async: false
  use Oban.Testing, repo: Mydia.Repo

  import Phoenix.LiveViewTest
  import Mydia.AccountsFixtures
  import Mydia.MediaFixtures

  # Same zone derivation as the LiveView's `today`.
  defp today do
    Mydia.TimeDisplay.for_user(nil, "en").time_zone
    |> DateTime.now!()
    |> DateTime.to_date()
  end

  setup do
    engine = if Mydia.DB.postgres?(), do: Oban.Engines.Basic, else: Oban.Engines.Lite
    start_supervised!({Oban, repo: Mydia.Repo, engine: engine, testing: :manual})

    yesterday = Date.add(today(), -1)
    show = media_item_fixture(%{type: "tv_show", title: "The Copper Orchard"})

    episode =
      episode_fixture(%{media_item_id: show.id, air_date: yesterday, title: "Seedfall"})

    %{yesterday: yesterday, show: show, episode: episode}
  end

  # "in_cinemas", so a movie released yesterday has reached its Minimum
  # Availability and counts as missing.
  defp movie_fixture(title, date) do
    media_item_fixture(%{
      type: "movie",
      title: title,
      minimum_availability: "in_cinemas",
      metadata: %{
        provider_id: "#{System.unique_integer([:positive])}",
        provider: :metadata_relay,
        media_type: :movie,
        release_date: date
      }
    })
  end

  defp missing_entry(%{scope: scope}) do
    {[entry | _], _total} = Mydia.Media.list_calendar_missing(scope, today())
    entry
  end

  describe "as an admin" do
    setup %{conn: conn} do
      admin = admin_user_fixture()
      %{conn: log_in_user(conn, admin), scope: Mydia.Accounts.Scope.for_user(admin)}
    end

    test "lists an aired monitored episode without files", %{conn: conn, episode: episode} do
      {:ok, view, _html} = live(conn, ~p"/calendar")

      assert has_element?(view, "#calendar-missing")
      assert has_element?(view, "#missing-episode-#{episode.id}")
      assert has_element?(view, "#missing-search-episode-#{episode.id}")
    end

    test "does not list an unmonitored aired episode", %{conn: conn, show: show, yesterday: y} do
      other =
        episode_fixture(%{media_item_id: show.id, air_date: y, title: "Hush", monitored: false})

      {:ok, view, _html} = live(conn, ~p"/calendar")

      assert has_element?(view, "#calendar-missing")
      refute has_element?(view, "#missing-episode-#{other.id}")
    end

    test "Search queues that episode, shows Queued and relabels the button", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar")

      view |> element("#missing-search-episode-#{ctx.episode.id}") |> render_click()

      assert_enqueued(
        worker: Mydia.Jobs.TVShowSearch,
        args: %{"mode" => "specific", "episode_id" => ctx.episode.id, "bypass_delay" => true}
      )

      assert has_element?(view, "#missing-queued-episode-#{ctx.episode.id}")

      assert has_element?(
               view,
               "#missing-search-episode-#{ctx.episode.id}",
               "Search again"
             )
    end

    test "a queued row can still be searched again", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar")
      button = "#missing-search-episode-#{ctx.episode.id}"

      view |> element(button) |> render_click()
      html = view |> element(button) |> render_click()

      assert html =~ "Searching for The Copper Orchard"
      assert has_element?(view, "#missing-queued-episode-#{ctx.episode.id}")

      assert [_one] =
               all_enqueued(
                 worker: Mydia.Jobs.TVShowSearch,
                 args: %{"mode" => "specific", "episode_id" => ctx.episode.id}
               )
    end

    test "Search all queues every listed episode and movie", ctx do
      movie =
        movie_fixture("Harbor of Quiet Lanterns", ctx.yesterday)

      {:ok, view, _html} = live(ctx.conn, ~p"/calendar")

      view |> element("#missing-search-all") |> render_click()

      assert_enqueued(
        worker: Mydia.Jobs.TVShowSearch,
        args: %{"mode" => "specific", "episode_id" => ctx.episode.id, "bypass_delay" => true}
      )

      assert_enqueued(
        worker: Mydia.Jobs.MovieSearch,
        args: %{
          "mode" => "specific",
          "media_item_id" => movie.id,
          "bypass_delay" => true,
          "ignore_availability" => true
        }
      )

      assert has_element?(view, "#missing-queued-episode-#{ctx.episode.id}")
      assert has_element?(view, "#missing-queued-movie-#{movie.id}")
      assert render(view) =~ "Searching for 2 missing items"
    end

    test "Search all counts only newly queued jobs", ctx do
      {:ok, _job} = Mydia.Media.Calendar.Search.queue(missing_entry(ctx))

      movie_fixture("Harbor of Quiet Lanterns", ctx.yesterday)

      {:ok, view, _html} = live(ctx.conn, ~p"/calendar")

      html = view |> element("#missing-search-all") |> render_click()

      assert html =~ "Searching for 1 missing item"
    end

    test "Search all when every item is already queued says so", ctx do
      {:ok, _job} = Mydia.Media.Calendar.Search.queue(missing_entry(ctx))
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar")

      html = view |> element("#missing-search-all") |> render_click()

      assert html =~ "Already searching for these items"
      refute html =~ "Searching for 0"
      assert has_element?(view, "#missing-queued-episode-#{ctx.episode.id}")
    end

    test "Search all with nothing left missing queues nothing", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar")
      {:ok, _} = Mydia.Media.update_episode(ctx.episode, %{monitored: false})

      html = render_click(view, "search_all_missing", %{})

      assert html =~ "Nothing is missing"
      refute_enqueued(worker: Mydia.Jobs.TVShowSearch)
    end

    test "a patch recomputes today, so a tab left open past midnight moves on", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar")

      # Simulate a tab mounted the day before yesterday.
      :sys.replace_state(view.pid, fn state ->
        update_in(state.socket.assigns, &Map.put(&1, :today, Date.add(today(), -2)))
      end)

      render_patch(view, ~p"/calendar?view=week")

      assert :sys.get_state(view.pid).socket.assigns.today == today()
    end

    test "a forged id that is not in the missing list enqueues nothing", ctx do
      upcoming =
        episode_fixture(%{
          media_item_id: ctx.show.id,
          air_date: Date.add(today(), 3),
          title: "Later"
        })

      {:ok, view, _html} = live(ctx.conn, ~p"/calendar")

      render_click(view, "search_missing", %{"type" => "episode", "id" => upcoming.id})
      render_click(view, "search_missing", %{"type" => "movie", "id" => 999_999_999})
      render_click(view, "search_missing", %{"type" => "bogus", "id" => "nope"})

      refute_enqueued(worker: Mydia.Jobs.TVShowSearch)
      refute_enqueued(worker: Mydia.Jobs.MovieSearch)
      assert has_element?(view, "#calendar-missing")
    end

    test "is not shown outside the agenda view", %{conn: conn} do
      {:ok, view, _html} = live(conn, ~p"/calendar?view=month")
      refute has_element?(view, "#calendar-missing")

      {:ok, view, _html} = live(conn, ~p"/calendar?view=week")
      refute has_element?(view, "#calendar-missing")
    end

    test "is absent when nothing is missing", %{conn: conn, episode: episode} do
      {:ok, _} = Mydia.Media.update_episode(episode, %{monitored: false})
      {:ok, view, _html} = live(conn, ~p"/calendar")
      refute has_element?(view, "#calendar-missing")
    end
  end

  describe "as a read-only user" do
    setup %{conn: conn} do
      %{conn: log_in_user(conn, user_fixture(%{role: "readonly"}))}
    end

    test "has no Missing section and cannot queue searches", %{conn: conn, episode: episode} do
      {:ok, view, _html} = live(conn, ~p"/calendar")

      refute has_element?(view, "#calendar-missing")

      render_click(view, "search_all_missing", %{})
      render_click(view, "search_missing", %{"type" => "episode", "id" => episode.id})

      refute_enqueued(worker: Mydia.Jobs.TVShowSearch)
      refute_enqueued(worker: Mydia.Jobs.MovieSearch)
    end
  end
end
