defmodule Mydia.Downloads.QueriesTest do
  use Mydia.DataCase, async: true

  import Mydia.DownloadsFixtures
  import Mydia.MediaFixtures

  alias Mydia.Downloads.{Download, Queries}

  describe "in_flight/1" do
    test "keeps fresh and completed-but-not-imported downloads only" do
      item = media_item_fixture(%{title: "The Copper Orchard"})
      now = DateTime.utc_now() |> DateTime.truncate(:second)

      fresh = download_fixture(%{media_item_id: item.id})
      completed = download_fixture(%{media_item_id: item.id, completed_at: now})

      _imported =
        download_fixture(%{media_item_id: item.id, completed_at: now, imported_at: now})

      _errored = download_fixture(%{media_item_id: item.id, error_message: "tracker said no"})

      _removal =
        download_fixture(%{
          media_item_id: item.id,
          removal_requested_at: now,
          removal_kind: "cancel"
        })

      _import_failed = download_fixture(%{media_item_id: item.id, import_failed_at: now})
      _client_removed = download_fixture(%{media_item_id: item.id, client_removed_at: now})

      ids =
        Download
        |> Queries.in_flight()
        |> select([d], d.id)
        |> Repo.all()
        |> MapSet.new()

      assert ids == MapSet.new([fresh.id, completed.id])
    end

    test "keeps a failed import that still has a retry scheduled" do
      item = media_item_fixture(%{title: "The Lantern Ferry"})
      now = DateTime.utc_now() |> DateTime.truncate(:second)

      retrying =
        download_fixture(%{
          media_item_id: item.id,
          completed_at: now,
          import_failed_at: now,
          import_next_retry_at: DateTime.add(now, 300, :second)
        })

      _gave_up =
        download_fixture(%{media_item_id: item.id, completed_at: now, import_failed_at: now})

      _retrying_but_removed =
        download_fixture(%{
          media_item_id: item.id,
          import_failed_at: now,
          import_next_retry_at: DateTime.add(now, 300, :second),
          removal_requested_at: now,
          removal_kind: "cancel"
        })

      assert [%Download{id: id}] =
               Download
               |> Queries.in_flight()
               |> Repo.all()

      assert id == retrying.id
    end

    test "composes with an existing query" do
      item = media_item_fixture(%{title: "Harbor of Quiet Lanterns"})
      other = media_item_fixture(%{title: "The Salt Cartographer"})
      mine = download_fixture(%{media_item_id: item.id})
      _theirs = download_fixture(%{media_item_id: other.id})

      assert [%Download{id: id}] =
               from(d in Download, where: d.media_item_id == ^item.id)
               |> Queries.in_flight()
               |> Repo.all()

      assert id == mine.id
    end
  end
end
