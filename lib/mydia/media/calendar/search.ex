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
  Inserts a search job per entry and returns how many were newly inserted.

  Each job goes through `Mydia.Jobs.insert/1`, so the workers' uniqueness is
  honoured: a job that conflicts with one already queued is not counted.
  """
  @spec queue_all([CalendarEntry.t()]) :: non_neg_integer()
  def queue_all(entries) when is_list(entries) do
    Enum.count(entries, fn entry ->
      match?({:ok, %Oban.Job{conflict?: false}}, queue(entry))
    end)
  end

  defp job_changeset(%CalendarEntry{type: "episode", id: id}) do
    TVShowSearch.new(%{mode: "specific", episode_id: id, bypass_delay: true})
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
