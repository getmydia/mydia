defmodule Mydia.Media.Calendar.SearchTest do
  use Mydia.DataCase
  use Oban.Testing, repo: Mydia.Repo

  alias Mydia.Media.Calendar.Search
  alias Mydia.Media.Structs.CalendarEntry

  setup do
    engine = if Mydia.DB.postgres?(), do: Oban.Engines.Basic, else: Oban.Engines.Lite
    start_supervised!({Oban, repo: Mydia.Repo, engine: engine, testing: :manual})
    :ok
  end

  defp episode(id) do
    CalendarEntry.new_episode(
      id: id,
      air_date: ~D[2026-01-15],
      title: "The Lantern Road",
      season_number: 1,
      episode_number: id,
      media_item_id: 10,
      media_item_title: "The Copper Orchard",
      media_item_type: "tv_show",
      has_files: false,
      has_downloads: false,
      monitored: true,
      status: :missing
    )
  end

  defp movie(id) do
    CalendarEntry.new_movie(
      id: id,
      air_date: ~D[2026-01-15],
      title: "Harbor of Quiet Lanterns",
      media_item_id: id,
      media_item_title: "Harbor of Quiet Lanterns",
      media_item_type: "movie",
      has_files: false,
      has_downloads: false,
      monitored: true,
      status: :missing
    )
  end

  describe "queue/1" do
    test "queues a specific TVShowSearch for an episode" do
      assert {:ok, %Oban.Job{}} = Search.queue(episode(42))

      assert_enqueued(
        worker: Mydia.Jobs.TVShowSearch,
        args: %{"mode" => "specific", "episode_id" => 42, "bypass_delay" => true}
      )
    end

    test "queues a MovieSearch that bypasses the delay and availability for a movie" do
      assert {:ok, %Oban.Job{}} = Search.queue(movie(7))

      assert_enqueued(
        worker: Mydia.Jobs.MovieSearch,
        args: %{
          "mode" => "specific",
          "media_item_id" => 7,
          "bypass_delay" => true,
          "ignore_availability" => true
        }
      )
    end
  end

  describe "queue_all/1" do
    test "inserts one job per entry and returns the count" do
      entries = [episode(1), episode(2), movie(3)]

      assert Search.queue_all(entries) == 3
      assert length(all_enqueued(worker: Mydia.Jobs.TVShowSearch)) == 2
      assert length(all_enqueued(worker: Mydia.Jobs.MovieSearch)) == 1
    end

    test "calling twice with the same entries leaves one job per entry" do
      entries = [episode(1), episode(2), movie(3)]

      assert Search.queue_all(entries) == 3
      assert Search.queue_all(entries) == 0
      assert length(all_enqueued(worker: Mydia.Jobs.TVShowSearch)) == 2
      assert length(all_enqueued(worker: Mydia.Jobs.MovieSearch)) == 1
    end

    test "returns 0 for an empty list" do
      assert Search.queue_all([]) == 0
      assert all_enqueued() == []
    end
  end
end
