defmodule Mydia.Media.CalendarTest do
  use Mydia.DataCase, async: true

  import Mydia.AccountsFixtures
  import Mydia.DownloadsFixtures
  import Mydia.MediaFixtures

  alias Mydia.Accounts.Scope
  alias Mydia.Media
  alias Mydia.Media.{Calendar, Episode}
  alias Mydia.Media.Structs.CalendarEntry

  @today ~D[2026-12-13]

  defp scope, do: Scope.for_user(admin_user_fixture())

  defp range(from, to), do: Date.range(Date.add(@today, from), Date.add(@today, to))

  defp show_fixture(title, attrs \\ %{}),
    do: media_item_fixture(Map.merge(%{type: "tv_show", title: title}, attrs))

  defp movie_fixture(title, release_date, attrs \\ %{}) do
    media_item_fixture(
      Map.merge(
        %{
          type: "movie",
          title: title,
          metadata: %{
            provider_id: "#{System.unique_integer([:positive])}",
            provider: :metadata_relay,
            media_type: :movie,
            release_date: release_date
          }
        },
        attrs
      )
    )
  end

  defp aired(show, offset, attrs \\ %{}) do
    episode_fixture(
      Map.merge(
        %{media_item_id: show.id, season_number: 1, air_date: Date.add(@today, offset)},
        attrs
      )
    )
  end

  defp entries(scope, range, opts \\ []),
    do: Calendar.list_entries(scope, range, Keyword.put_new(opts, :today, @today))

  defp find(entries, id), do: Enum.find(entries, &(&1.id == id))

  describe "list_entries/3 type filter" do
    setup do
      show = show_fixture("The Copper Orchard")
      episode = aired(show, 0, %{title: "Seedfall"})
      movie = movie_fixture("Harbor of Quiet Lanterns", @today)
      %{episode: episode, movie: movie, scope: scope()}
    end

    test ":all returns the episode and the movie", ctx do
      ids = ctx.scope |> entries(range(0, 0), type: :all) |> Enum.map(& &1.id)
      assert Enum.sort(ids) == Enum.sort([ctx.episode.id, ctx.movie.id])
    end

    test "defaults to :all", ctx do
      assert length(entries(ctx.scope, range(0, 0))) == 2
    end

    test ":movie returns only the movie", ctx do
      assert [%CalendarEntry{type: "movie", id: id}] =
               entries(ctx.scope, range(0, 0), type: :movie)

      assert id == ctx.movie.id
    end

    test ":tv_show returns only the episode", ctx do
      assert [%CalendarEntry{type: "episode", id: id}] =
               entries(ctx.scope, range(0, 0), type: :tv_show)

      assert id == ctx.episode.id
    end

    test "requires :today", ctx do
      assert_raise KeyError, fn -> Calendar.list_entries(ctx.scope, range(0, 0), []) end
    end

    test "Media.list_calendar_entries/3 delegates", ctx do
      assert length(Media.list_calendar_entries(ctx.scope, range(0, 0), today: @today)) == 2
    end
  end

  describe "list_entries/3 sorting" do
    test "sorts by air date, then show title" do
      zebra = show_fixture("Zephyr Lane")
      apple = show_fixture("Amber Causeway")
      later = aired(zebra, 2)
      z_today = aired(zebra, 0)
      a_today = aired(apple, 0)
      movie = movie_fixture("Midway Lantern", @today)

      ids = scope() |> entries(range(0, 3)) |> Enum.map(& &1.id)
      assert ids == [a_today.id, movie.id, z_today.id, later.id]
    end
  end

  describe "list_entries/3 monitored" do
    setup do
      show = show_fixture("The Copper Orchard")
      unmonitored_episode = aired(show, 0, %{monitored: false})
      unmonitored_movie = movie_fixture("Harbor of Quiet Lanterns", @today, %{monitored: false})

      unmonitored_show = show_fixture("The Salt Cartographer", %{monitored: false})
      show_off_episode = aired(unmonitored_show, 0)

      %{
        episode: unmonitored_episode,
        movie: unmonitored_movie,
        show_off_episode: show_off_episode,
        scope: scope()
      }
    end

    test "monitored_only: true excludes unmonitored episodes, shows and movies", ctx do
      assert entries(ctx.scope, range(0, 0), monitored_only: true) == []
    end

    test "monitored_only: false keeps them, flagged monitored: false", ctx do
      result = entries(ctx.scope, range(0, 0), monitored_only: false)
      assert length(result) == 3
      assert Enum.all?(result, &(&1.monitored == false))
      assert find(result, ctx.episode.id)
      assert find(result, ctx.movie.id)
      assert find(result, ctx.show_off_episode.id)
    end

    test "an episode of a monitored show that is itself monitored is monitored" do
      show = show_fixture("Harbor Bells")
      episode = aired(show, 0)
      assert %CalendarEntry{monitored: true} = find(entries(scope(), range(0, 0)), episode.id)
    end
  end

  describe "list_entries/3 status" do
    setup do
      %{show: show_fixture("The Copper Orchard"), scope: scope()}
    end

    test "an episode with a real file is :downloaded", ctx do
      episode = aired(ctx.show, -1)
      media_file_fixture(%{episode_id: episode.id})
      entry = find(entries(ctx.scope, range(-1, -1)), episode.id)
      assert entry.status == :downloaded
      assert entry.has_files
    end

    test "the trailing episode of a multi-episode file is :downloaded", ctx do
      primary = aired(ctx.show, -1)
      trailing = aired(ctx.show, -1)
      file = media_file_fixture(%{episode_id: primary.id})

      Repo.insert!(%Mydia.Library.MediaFileEpisode{
        media_file_id: file.id,
        episode_id: trailing.id
      })

      entry = find(entries(ctx.scope, range(-1, -1)), trailing.id)
      assert entry.status == :downloaded
    end

    test "an episode whose only file is trashed is not :downloaded", ctx do
      episode = aired(ctx.show, -1)

      media_file_fixture(%{
        episode_id: episode.id,
        trashed_at: DateTime.utc_now() |> DateTime.truncate(:second)
      })

      assert find(entries(ctx.scope, range(-1, -1)), episode.id).status == :missing
    end

    test "an episode airing tomorrow is :upcoming", ctx do
      episode = aired(ctx.show, 1)
      assert find(entries(ctx.scope, range(1, 1)), episode.id).status == :upcoming
    end

    test "an aired episode with only an errored download is :missing", ctx do
      episode = aired(ctx.show, -2)

      download_fixture(%{
        media_item_id: ctx.show.id,
        episode_id: episode.id,
        error_message: "tracker said no"
      })

      entry = find(entries(ctx.scope, range(-2, -2)), episode.id)
      assert entry.status == :missing
      refute entry.has_downloads
    end

    test "an aired episode with a fresh download is :downloading", ctx do
      episode = aired(ctx.show, -2)
      download_fixture(%{media_item_id: ctx.show.id, episode_id: episode.id})
      entry = find(entries(ctx.scope, range(-2, -2)), episode.id)
      assert entry.status == :downloading
      assert entry.has_downloads
    end

    test "an episode airing today with nothing is :missing", ctx do
      episode = aired(ctx.show, 0)
      assert find(entries(ctx.scope, range(0, 0)), episode.id).status == :missing
    end

    test "a movie whose only file is a trailer is not :downloaded", ctx do
      movie = movie_fixture("Harbor of Quiet Lanterns", Date.add(@today, -3))
      media_file_fixture(%{media_item_id: movie.id, extra_kind: :trailer})
      entry = find(entries(ctx.scope, range(-3, -3)), movie.id)
      refute entry.has_files
      assert entry.status == :missing
    end

    test "a movie with a real file is :downloaded and one with a fresh download is :downloading",
         ctx do
      owned = movie_fixture("Harbor of Quiet Lanterns", Date.add(@today, -3))
      media_file_fixture(%{media_item_id: owned.id})
      grabbing = movie_fixture("The Salt Cartographer", Date.add(@today, -3))
      download_fixture(%{media_item_id: grabbing.id})

      result = entries(ctx.scope, range(-3, -3))
      assert find(result, owned.id).status == :downloaded
      assert find(result, grabbing.id).status == :downloading
    end
  end

  describe "restrictions" do
    test "a restricted user never sees a show outside their categories" do
      allowed =
        categorized_media_item_fixture(%{type: "tv_show", title: "Lantern Fox"}, :anime_series)

      hidden =
        categorized_media_item_fixture(%{type: "tv_show", title: "The Copper Orchard"}, :tv_show)

      visible_episode = aired(allowed, 0)
      _hidden_episode = aired(hidden, 0)

      # "in_cinemas" so only the restriction, not Minimum Availability, keeps
      # it out of the Missing list.
      hidden_movie =
        movie_fixture("Harbor of Quiet Lanterns", @today, %{minimum_availability: "in_cinemas"})
        |> then(&Media.update_category(Scope.system(), &1, :movie, override: true))
        |> elem(1)

      scope =
        Scope.for_user(restricted_user_fixture(%{allowed_categories: ["anime_series"]}))

      ids = scope |> entries(range(0, 0)) |> Enum.map(& &1.id)
      assert ids == [visible_episode.id]
      refute hidden_movie.id in ids

      {missing, 1} = Calendar.list_missing(scope, Date.add(@today, 1))
      assert Enum.map(missing, & &1.id) == [visible_episode.id]
    end
  end

  describe "list_missing/2" do
    setup do
      %{show: show_fixture("The Copper Orchard"), scope: scope()}
    end

    test "covers today - 30 through today - 1", ctx do
      too_old = aired(ctx.show, -31)
      oldest = aired(ctx.show, -30)
      yesterday = aired(ctx.show, -1)
      today = aired(ctx.show, 0)

      {entries, total} = Calendar.list_missing(ctx.scope, @today)
      ids = Enum.map(entries, & &1.id)

      assert ids == [oldest.id, yesterday.id]
      assert total == 2
      refute too_old.id in ids
      refute today.id in ids
    end

    test "excludes unmonitored, downloading and downloaded items", ctx do
      _unmonitored = aired(ctx.show, -5, %{monitored: false})
      downloading = aired(ctx.show, -5)
      download_fixture(%{media_item_id: ctx.show.id, episode_id: downloading.id})
      downloaded = aired(ctx.show, -5)
      media_file_fixture(%{episode_id: downloaded.id})

      _unmonitored_movie =
        movie_fixture("Harbor of Quiet Lanterns", Date.add(@today, -5), %{monitored: false})

      missing_movie =
        movie_fixture("The Salt Cartographer", Date.add(@today, -5), %{
          minimum_availability: "in_cinemas"
        })

      assert {[%CalendarEntry{id: id, status: :missing, monitored: true}], 1} =
               Calendar.list_missing(ctx.scope, @today)

      assert id == missing_movie.id
    end

    test "leaves out a movie that has not reached its Minimum Availability", ctx do
      # Theatrical release 5 days ago, no digital or physical date yet: under
      # "released" it becomes eligible only at release + 90 days.
      waiting =
        movie_fixture("The Salt Cartographer", Date.add(@today, -5), %{
          minimum_availability: "released"
        })

      {entries, total} = Calendar.list_missing(ctx.scope, @today)

      refute waiting.id in Enum.map(entries, & &1.id)
      assert total == 0
    end

    test "lists the same movie once its Minimum Availability is reached", ctx do
      eligible =
        movie_fixture("The Salt Cartographer", Date.add(@today, -5), %{
          minimum_availability: "in_cinemas"
        })

      assert {[%CalendarEntry{id: id, type: "movie", status: :missing}], 1} =
               Calendar.list_missing(ctx.scope, @today)

      assert id == eligible.id
    end

    test "caps at 200 entries, oldest first, and reports the full total", ctx do
      now = DateTime.utc_now() |> DateTime.truncate(:second)

      rows =
        for n <- 1..205 do
          %{
            media_item_id: ctx.show.id,
            season_number: 1,
            episode_number: n,
            title: "Lantern #{n}",
            monitored: true,
            air_date: Date.add(@today, -1 - rem(n, 30)),
            inserted_at: now,
            updated_at: now
          }
        end

      {205, _} = Repo.insert_all(Episode, rows)

      {entries, total} = Media.list_calendar_missing(ctx.scope, @today)

      assert total == 205
      assert length(entries) == 200
      dates = Enum.map(entries, & &1.air_date)
      assert hd(dates) == Date.add(@today, -30)
      assert dates == Enum.sort(dates, Date)
    end
  end

  describe "legacy wrappers" do
    test "list_episodes_by_air_date/4 and list_movies_by_release_date/4 carry status" do
      show = show_fixture("The Copper Orchard")
      episode = aired(show, 1)
      movie = movie_fixture("Harbor of Quiet Lanterns", Date.add(@today, -1))
      s = scope()

      assert [%CalendarEntry{status: :upcoming, monitored: true, id: e_id}] =
               Media.list_episodes_by_air_date(s, @today, Date.add(@today, 2), today: @today)

      assert e_id == episode.id

      assert [%CalendarEntry{status: :missing, monitored: true, id: m_id}] =
               Media.list_movies_by_release_date(s, Date.add(@today, -2), @today, today: @today)

      assert m_id == movie.id
    end
  end
end
