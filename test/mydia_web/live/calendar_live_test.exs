defmodule MydiaWeb.CalendarLiveTest do
  use MydiaWeb.ConnCase, async: false

  import Phoenix.LiveViewTest
  import Mydia.AccountsFixtures
  import Mydia.MediaFixtures

  alias Mydia.Accounts

  # The test user has no time zone preference, so the LiveView's `today` is
  # the instance zone's date, which is what this computes.
  defp today do
    Mydia.TimeDisplay.for_user(nil, "en").time_zone
    |> DateTime.now!()
    |> DateTime.to_date()
  end

  defp movie_fixture(title, date, attrs \\ %{}) do
    media_item_fixture(
      Map.merge(
        %{
          type: "movie",
          title: title,
          metadata: %{
            provider_id: "#{System.unique_integer([:positive])}",
            provider: :metadata_relay,
            media_type: :movie,
            release_date: date
          }
        },
        attrs
      )
    )
  end

  setup %{conn: conn} do
    today = today()
    user = admin_user_fixture()

    movie = movie_fixture("Harbor of Quiet Lanterns", today)
    unmonitored = movie_fixture("The Salt Cartographer", today, %{monitored: false})

    show = media_item_fixture(%{type: "tv_show", title: "The Copper Orchard"})
    episode = episode_fixture(%{media_item_id: show.id, air_date: today, title: "Seedfall"})

    %{
      conn: log_in_user(conn, user),
      user: user,
      today: today,
      movie: movie,
      unmonitored: unmonitored,
      show: show,
      episode: episode
    }
  end

  describe "agenda (default view)" do
    test "renders the agenda with the agenda switcher link current", %{conn: conn} do
      {:ok, view, _html} = live(conn, ~p"/calendar")

      assert has_element?(view, "#calendar-agenda")
      assert has_element?(view, "#calendar-view-agenda[aria-current=page]")
      refute has_element?(view, "#calendar-view-month[aria-current=page]")
      assert has_element?(view, "#calendar-legend")
      assert has_element?(view, "#calendar-filter-form select[name=type]")
      assert has_element?(view, "#calendar-filter-form input[name=monitored]")
    end

    test "an episode airing today sits in today's group and links to its show", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar")

      selector = "#agenda-day-#{ctx.today} #cal-episode-#{ctx.episode.id}"
      assert has_element?(view, selector)
      assert has_element?(view, "a#cal-episode-#{ctx.episode.id}[href='/media/#{ctx.show.id}']")
    end

    test "type=movie hides episodes and type=tv_show hides movies", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar?type=movie")
      assert has_element?(view, "#cal-movie-#{ctx.movie.id}")
      refute has_element?(view, "#cal-episode-#{ctx.episode.id}")

      {:ok, view, _html} = live(ctx.conn, ~p"/calendar?type=tv_show")
      refute has_element?(view, "#cal-movie-#{ctx.movie.id}")
      assert has_element?(view, "#cal-episode-#{ctx.episode.id}")
    end

    test "monitored=1 hides unmonitored items; otherwise they are flagged", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar")
      assert has_element?(view, "#cal-movie-#{ctx.unmonitored.id}[data-monitored=false]")
      assert has_element?(view, "#cal-movie-#{ctx.movie.id}[data-monitored=true]")

      {:ok, view, _html} = live(ctx.conn, ~p"/calendar?monitored=1")
      refute has_element?(view, "#cal-movie-#{ctx.unmonitored.id}")
      assert has_element?(view, "#cal-movie-#{ctx.movie.id}")
    end

    test "items carry their status", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar")

      assert has_element?(view, "#cal-movie-#{ctx.movie.id}[data-status=missing]")
    end

    test "shows the empty state when nothing is in range", %{conn: conn, today: today} do
      far = Date.add(today, 400)
      {:ok, view, _html} = live(conn, ~p"/calendar?date=#{Date.to_iso8601(far)}")

      assert has_element?(view, "#calendar-empty")
    end

    test "next patches the date forward 14 days", %{conn: conn, today: today} do
      {:ok, view, _html} = live(conn, ~p"/calendar")

      view |> element("#calendar-next") |> render_click()

      assert_patch(view, ~p"/calendar?date=#{Date.to_iso8601(Date.add(today, 14))}")
    end

    test "load more extends the range and disappears at 56 days", %{conn: conn} do
      {:ok, view, _html} = live(conn, ~p"/calendar")
      assert has_element?(view, "#calendar-load-more")

      view |> element("#calendar-load-more") |> render_click()
      assert_patch(view, ~p"/calendar?days=28")

      {:ok, view, _html} = live(conn, ~p"/calendar?days=56")
      refute has_element?(view, "#calendar-load-more")
    end

    test "changing the filter form patches the URL", %{conn: conn} do
      {:ok, view, _html} = live(conn, ~p"/calendar")

      view |> element("#calendar-filter-form") |> render_change(%{"type" => "movie"})

      assert_patch(view, ~p"/calendar?type=movie")
    end

    test "malformed params fall back to defaults and clamps", %{conn: conn} do
      {:ok, view, _html} =
        live(conn, "/calendar?date=2026-02-31&view=year&type=books&days=9999")

      assert has_element?(view, "#calendar-agenda")
      assert has_element?(view, "#calendar-view-agenda[aria-current=page]")
      refute has_element?(view, "#calendar-load-more")
    end
  end

  describe "month view" do
    test "renders today's cell, and a dropdown listing every item on a busy day", ctx do
      extra =
        for title <- ["The Lantern Keeper", "Paper Lighthouses", "A Quiet Tide"] do
          movie_fixture(title, ctx.today)
        end

      {:ok, view, _html} =
        live(ctx.conn, ~p"/calendar?view=month&date=#{Date.to_iso8601(ctx.today)}")

      assert has_element?(view, "#calendar-month")
      assert has_element?(view, "#calendar-view-month[aria-current=page]")
      assert has_element?(view, "#month-day-#{ctx.today}")

      # The day number opens the agenda at that date; today is the default
      # date, so its link carries no params at all.
      first = Date.beginning_of_month(ctx.today)
      href = if first == ctx.today, do: "/calendar", else: "/calendar?date=#{first}"
      assert has_element?(view, "#month-day-link-#{first}[href='#{href}']")

      ids =
        ["cal-episode-#{ctx.episode.id}", "cal-movie-#{ctx.movie.id}"] ++
          Enum.map([ctx.unmonitored | extra], &"cal-movie-#{&1.id}")

      for id <- ids do
        assert has_element?(view, "#month-more-#{ctx.today} ##{id}")
      end
    end

    test "items name their status for screen readers", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar?view=month")

      assert has_element?(
               view,
               "#cal-movie-#{ctx.movie.id} .status[role=img][aria-label=Missing]"
             )
    end
  end

  describe "week view" do
    test "starts on Sunday for a user who chose Sunday", ctx do
      {:ok, _} =
        ctx.user
        |> Accounts.get_user_preference!()
        |> Accounts.update_preference(%{"week_start" => "sunday"})

      {:ok, view, _html} = live(ctx.conn, ~p"/calendar?view=week")

      assert has_element?(view, "#calendar-week")
      assert has_element?(view, "#calendar-view-week[aria-current=page]")

      [first_id | _] =
        view
        |> render()
        |> LazyHTML.from_fragment()
        |> LazyHTML.query("#calendar-week [id^='week-day-']")
        |> LazyHTML.attribute("id")

      "week-day-" <> iso = first_id
      assert iso |> Date.from_iso8601!() |> Date.day_of_week() == 7
    end

    test "places today's episode in today's column", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar?view=week")

      assert has_element?(view, "#week-day-#{ctx.today} #cal-episode-#{ctx.episode.id}")
    end

    test "items name their status for screen readers", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/calendar?view=week")

      assert has_element?(
               view,
               "#cal-movie-#{ctx.movie.id} .status[role=img][aria-label=Missing]"
             )
    end
  end
end
