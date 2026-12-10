defmodule Mydia.Downloads.ActivitySummary do
  @moduledoc """
  What is downloading right now, for the Home Downloads tile.

  Reads only `Mydia.Downloads.ClientStatusCache`, never a client: the tile
  refreshes every few seconds while something is active, and a poll per
  refresh per open Home page would hammer every configured client. The cache
  is refreshed by `Mydia.Jobs.DownloadMonitor` every two minutes and by any
  page that polls the clients, so an entry older than five minutes means the
  client has stopped answering and its numbers are not shown.

  A download counts as active while it is neither completed, failed (in its
  client or on import) nor marked for removal. One whose client has no fresh cache entry still
  counts; it just adds nothing to the speed or progress.
  """

  import Ecto.Query, warn: false

  alias Mydia.Downloads.ClientStatusCache
  alias Mydia.Downloads.Download
  alias Mydia.Repo

  @stale_after_seconds 5 * 60

  defstruct active: 0, speed: nil, progress: nil

  @type t :: %__MODULE__{
          active: non_neg_integer(),
          speed: non_neg_integer() | nil,
          progress: float() | nil
        }

  @doc """
  The active download count, total speed in bytes per second and aggregate
  progress (0.0 to 1.0, weighted by size). Speed and progress are nil when no
  active download has a fresh cache entry.
  """
  @spec summary(DateTime.t()) :: t()
  def summary(now \\ DateTime.utc_now()) do
    rows =
      from(d in Download,
        where:
          is_nil(d.completed_at) and is_nil(d.import_failed_at) and
            is_nil(d.removal_requested_at) and is_nil(d.error_message),
        select: {d.download_client, d.download_client_id}
      )
      |> Repo.all()

    torrents =
      rows
      |> Enum.group_by(fn {client, _id} -> client end, fn {_client, id} -> id end)
      |> Enum.flat_map(fn {client, ids} -> fresh_torrents(client, ids, now) end)

    %__MODULE__{active: length(rows), speed: speed(torrents), progress: progress(torrents)}
  end

  defp fresh_torrents(nil, _ids, _now), do: []

  defp fresh_torrents(client, ids, now) do
    with {torrents_map, fetched_at} <- ClientStatusCache.get(client),
         true <- DateTime.diff(now, fetched_at) <= @stale_after_seconds do
      ids |> Enum.map(&Map.get(torrents_map, &1)) |> Enum.reject(&is_nil/1)
    else
      _ -> []
    end
  end

  defp speed([]), do: nil
  defp speed(torrents), do: torrents |> Enum.map(&(&1.download_speed || 0)) |> Enum.sum()

  # Each client's own 0-100 progress, weighted by size. Byte counters are not
  # used: Transmission's `downloadedEver` keeps counting after data is lost
  # and fetched again, so bytes over size can pass 100%.
  defp progress(torrents) do
    sized = Enum.filter(torrents, &(is_integer(&1.size) and &1.size > 0))
    total = sized |> Enum.map(& &1.size) |> Enum.sum()

    if total > 0 do
      done = sized |> Enum.map(&(&1.size * clamp(&1.progress) / 100)) |> Enum.sum()
      done / total
    end
  end

  defp clamp(value) when is_number(value), do: value |> max(0) |> min(100)
  defp clamp(_), do: 0
end
