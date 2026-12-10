defmodule Mydia.Media.HomeCountsTest do
  @moduledoc "The counts behind the Home Movies and TV Shows tiles."
  use Mydia.DataCase, async: true

  import Mydia.MediaFixtures

  alias Mydia.Accounts.Scope
  alias Mydia.Media
  alias Mydia.Media.MediaItem

  defp admin_scope, do: Scope.for_user(Mydia.AccountsFixtures.admin_user_fixture())

  defp backdate!(%MediaItem{} = item, days) do
    at = DateTime.utc_now() |> DateTime.add(-days, :day) |> DateTime.truncate(:second)
    item |> Ecto.Changeset.change(inserted_at: at) |> Repo.update!()
  end

  describe "count_added_since/4" do
    test "counts items of one type inserted at or after the cut-off" do
      media_item_fixture(%{type: "movie", title: "Lantern Harbor"})
      media_item_fixture(%{type: "movie", title: "The Copper Orchard"})
      media_item_fixture(%{type: "movie", title: "Quiet Meridian"}) |> backdate!(10)
      media_item_fixture(%{type: "tv_show", title: "Saltmarsh Station"})

      since = DateTime.add(DateTime.utc_now(), -7, :day)

      assert Media.count_added_since(admin_scope(), "movie", since) == 2
      assert Media.count_added_since(admin_scope(), "tv_show", since) == 1
    end
  end

  describe "count_downloaded_episodes/2" do
    test "counts episodes that have a file, once each" do
      show = media_item_fixture(%{type: "tv_show", title: "Saltmarsh Station"})
      with_file = episode_fixture(%{media_item_id: show.id, season_number: 1, episode_number: 1})
      _without = episode_fixture(%{media_item_id: show.id, season_number: 1, episode_number: 2})

      media_file_fixture(%{episode_id: with_file.id})

      assert Media.count_downloaded_episodes(admin_scope()) == 1
    end
  end
end
