defmodule Mydia.Media.Calendar.Search do
  @moduledoc """
  Queues background searches for calendar entries.

  The job args mirror `MydiaWeb.MediaLive.Show.SearchEvents.auto_search_download/2`
  so a search started from the calendar behaves like one started from the
  media page: a movie bypasses the release delay and availability check, an
  episode runs a "specific" search.
  """

  alias Mydia.Jobs.{MovieSearch, TVShowSearch}
  alias Mydia.Media.Structs.CalendarEntry

  @doc "Inserts a search job for one entry."
  @spec queue(CalendarEntry.t()) :: {:ok, Oban.Job.t()} | {:error, term()}
  def queue(%CalendarEntry{} = entry) do
    entry |> job_changeset() |> Mydia.Jobs.insert()
  end

  @doc """
  Inserts search jobs for all entries in one `Oban.insert_all/1` and returns
  how many were inserted.

  `insert_all/1` does not honour the workers' uniqueness options on this
  project's engines (see `test/README.md`), so callers must not rely on it to
  dedupe repeated clicks.
  """
  @spec queue_all([CalendarEntry.t()]) :: non_neg_integer()
  def queue_all([]), do: 0

  def queue_all(entries) when is_list(entries) do
    entries |> Enum.map(&job_changeset/1) |> Oban.insert_all() |> length()
  end

  defp job_changeset(%CalendarEntry{type: "episode", id: id}) do
    TVShowSearch.new(%{mode: "specific", episode_id: id})
  end

  defp job_changeset(%CalendarEntry{type: "movie", id: id}) do
    MovieSearch.new(%{
      mode: "specific",
      media_item_id: id,
      bypass_delay: true,
      ignore_availability: true
    })
  end
end
