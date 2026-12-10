defmodule Mydia.Library.StorageSummaryTest do
  use Mydia.DataCase, async: true

  import Mydia.MediaFixtures
  import Mydia.SettingsFixtures

  alias Mydia.Library
  alias Mydia.Settings.LibraryPath

  describe "storage_breakdown/0" do
    test "sums non-trashed files by library type" do
      movies = library_path_fixture(%{type: "movies"})
      series = library_path_fixture(%{type: "series"})
      mixed = library_path_fixture(%{type: "mixed"})

      media_file_fixture(%{library_path_id: movies.id, size: 100})
      show = media_item_fixture(%{type: "tv_show"})
      episode = episode_fixture(%{media_item_id: show.id})
      media_file_fixture(%{library_path_id: series.id, episode_id: episode.id, size: 50})
      media_file_fixture(%{library_path_id: mixed.id, size: 30})

      trashed = media_file_fixture(%{library_path_id: movies.id, size: 999})

      trashed
      |> Ecto.Changeset.change(trashed_at: DateTime.utc_now() |> DateTime.truncate(:second))
      |> Repo.update!()

      assert Library.storage_breakdown() == %{movies: 100, tv: 50, other: 30, total: 180}
    end

    test "skips disabled library paths, which capacity does not measure either" do
      enabled = library_path_fixture(%{type: "movies"})
      disabled = library_path_fixture(%{type: "movies"})
      media_file_fixture(%{library_path_id: enabled.id, size: 100})
      media_file_fixture(%{library_path_id: disabled.id, size: 2000})

      disabled |> Ecto.Changeset.change(disabled: true) |> Repo.update!()

      assert Library.storage_breakdown() == %{movies: 100, tv: 0, other: 0, total: 100}
    end

    test "is all zeros with no files" do
      assert Library.storage_breakdown() == %{movies: 0, tv: 0, other: 0, total: 0}
    end
  end

  describe "storage_capacity/2" do
    defp stat_for(volumes) do
      fn path -> Map.fetch!(volumes, path) end
    end

    test "counts two paths on one volume once" do
      paths = [%LibraryPath{path: "/media/movies"}, %LibraryPath{path: "/media/tv"}]
      vol = {:ok, %{source: "/dev/sda1", mount: "/media", total: 1000, free: 400}}

      assert {:ok, %{total: 1000, free: 400}} ==
               Library.storage_capacity(
                 stat_for(%{"/media/movies" => vol, "/media/tv" => vol}),
                 paths
               )
    end

    test "adds distinct volumes together" do
      paths = [%LibraryPath{path: "/a"}, %LibraryPath{path: "/b"}]

      stat =
        stat_for(%{
          "/a" => {:ok, %{source: "/dev/sda1", mount: "/a", total: 1000, free: 400}},
          "/b" => {:ok, %{source: "/dev/sdb1", mount: "/b", total: 500, free: 100}}
        })

      assert {:ok, %{total: 1500, free: 500}} == Library.storage_capacity(stat, paths)
    end

    test "is unknown when any library lives on S3, since its usage cannot be measured" do
      paths = [%LibraryPath{path: "/a"}, %LibraryPath{path: "s3://bucket/media"}]

      stat =
        stat_for(%{"/a" => {:ok, %{source: "/dev/sda1", mount: "/a", total: 10, free: 5}}})

      assert :unknown == Library.storage_capacity(stat, paths)
    end

    test "is unknown when any local volume cannot be measured" do
      paths = [%LibraryPath{path: "/a"}, %LibraryPath{path: "/gone"}]

      stat =
        stat_for(%{
          "/a" => {:ok, %{source: "/dev/sda1", mount: "/a", total: 10, free: 5}},
          "/gone" => {:error, {:df_failed, 1, "No such file or directory"}}
        })

      assert :unknown == Library.storage_capacity(stat, paths)
    end

    test "is unknown when a volume does not answer in time, such as a hung network mount" do
      paths = [%LibraryPath{path: "/a"}, %LibraryPath{path: "/hung"}]

      stat = fn
        "/hung" ->
          Process.sleep(:infinity)

        "/a" ->
          {:ok, %{source: "/dev/sda1", mount: "/a", total: 10, free: 5}}
      end

      assert :unknown == Mydia.Library.StorageSummary.capacity(stat, paths, 50)
    end

    test "waits one timeout in all, however many volumes hang" do
      count = System.schedulers_online() * 3
      paths = for n <- 1..count, do: %LibraryPath{path: "/hung/#{n}"}

      {micros, result} =
        :timer.tc(fn ->
          Mydia.Library.StorageSummary.capacity(fn _ -> Process.sleep(:infinity) end, paths, 100)
        end)

      assert result == :unknown
      assert micros < 250_000
    end

    test "is unknown with no local libraries" do
      assert :unknown ==
               Library.storage_capacity(fn _ -> flunk("no stat") end, [
                 %LibraryPath{path: "s3://bucket/media"}
               ])

      assert :unknown == Library.storage_capacity(fn _ -> flunk("no stat") end, [])
    end
  end
end
