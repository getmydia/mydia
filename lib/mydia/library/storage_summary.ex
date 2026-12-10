defmodule Mydia.Library.StorageSummary do
  @moduledoc """
  Where the library's storage goes, for the Home Storage tile.

  `breakdown/0` is one grouped query over media files, split by the type of
  the library path each file lives in. `capacity/2` measures the volumes the
  local library paths sit on. Capacity is all or nothing: one unmeasurable
  volume (an unmounted share, a deleted directory) makes it `:unknown`, because
  a partial total would understate the disk and overstate the percentage used.
  S3 libraries have no capacity to measure, so they only ever count as used.
  """

  import Ecto.Query, warn: false

  alias Mydia.Downloads.BuiltIn.DiskSpace
  alias Mydia.Library.MediaFile
  alias Mydia.Repo
  alias Mydia.Settings
  alias Mydia.Settings.LibraryPath
  alias Mydia.Storage.Location

  @stat_timeout_ms 5_000

  @type breakdown :: %{
          movies: non_neg_integer(),
          tv: non_neg_integer(),
          other: non_neg_integer(),
          total: non_neg_integer()
        }

  @doc """
  Bytes used by non-trashed media files, by library type: `:movies` paths,
  `:series` paths (as `tv`), and `:mixed` paths (as `other`).

  Disabled paths are left out, as they are in `capacity/3`: a removed library
  keeps its file rows, and counting them against volumes that no longer
  include theirs could push usage past the measured capacity.
  """
  @spec breakdown() :: breakdown()
  def breakdown do
    sums =
      from(f in MediaFile,
        join: p in LibraryPath,
        on: p.id == f.library_path_id,
        where: is_nil(f.trashed_at),
        where: p.disabled == false or is_nil(p.disabled),
        group_by: p.type,
        select: {p.type, sum(f.size)}
      )
      |> Repo.all()
      |> Map.new(fn {type, sum} -> {type, to_integer(sum)} end)

    movies = Map.get(sums, :movies, 0)
    tv = Map.get(sums, :series, 0)
    other = sums |> Map.drop([:movies, :series]) |> Map.values() |> Enum.sum()

    %{movies: movies, tv: tv, other: other, total: movies + tv + other}
  end

  @doc """
  Total and free bytes across the distinct volumes holding the local library
  paths, or `:unknown` when there are none, any is on S3, or any one cannot
  be measured.

  `stat_fun` defaults to `DiskSpace.stat/1` and `paths` to the enabled library
  paths; both are arguments so tests need no real volumes. Each volume gets
  `timeout_ms` to answer, because `df` on a hung network mount blocks forever
  and the Storage tile would otherwise wait with it.
  """
  @spec capacity(
          (Path.t() -> {:ok, map()} | {:error, term()}),
          [LibraryPath.t()] | nil,
          timeout()
        ) ::
          {:ok, %{total: non_neg_integer(), free: non_neg_integer()}} | :unknown
  def capacity(stat_fun \\ &DiskSpace.stat/1, paths \\ nil, timeout_ms \\ @stat_timeout_ms) do
    configured =
      (paths || Settings.list_library_paths())
      |> Enum.map(& &1.path)
      |> Enum.reject(&is_nil/1)

    # The breakdown counts S3 media too, and `df` cannot size a bucket, so a
    # Free segment measured from the local volumes alone would not describe
    # the same storage as the bar it sits in.
    if configured == [] or Enum.any?(configured, &Location.s3_path?/1),
      do: :unknown,
      else: measure(configured, stat_fun, timeout_ms)
  end

  defp measure(local, stat_fun, timeout_ms) do
    stats =
      local
      # Probe every volume at once: the timeout applies per task, so with the
      # default concurrency a few hung mounts would wait it out in waves.
      |> Task.async_stream(stat_fun,
        timeout: timeout_ms,
        on_timeout: :kill_task,
        ordered: false,
        max_concurrency: max(length(local), 1)
      )
      |> Enum.to_list()

    if Enum.all?(stats, &match?({:ok, {:ok, _}}, &1)),
      do: {:ok, sum_volumes(stats)},
      else: :unknown
  end

  defp sum_volumes(stats) do
    volumes =
      stats
      |> Enum.map(fn {:ok, {:ok, v}} -> v end)
      |> Enum.uniq_by(&{&1.source, &1.mount})

    %{
      total: volumes |> Enum.map(& &1.total) |> Enum.sum(),
      free: volumes |> Enum.map(& &1.free) |> Enum.sum()
    }
  end

  defp to_integer(nil), do: 0
  defp to_integer(%Decimal{} = d), do: Decimal.to_integer(d)
  defp to_integer(n) when is_integer(n), do: n
  defp to_integer(n) when is_float(n), do: trunc(n)
end
