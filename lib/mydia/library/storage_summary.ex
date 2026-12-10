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

  @type breakdown :: %{
          movies: non_neg_integer(),
          tv: non_neg_integer(),
          other: non_neg_integer(),
          total: non_neg_integer()
        }

  @doc """
  Bytes used by non-trashed media files, by library type: `:movies` paths,
  `:series` paths (as `tv`), and `:mixed` paths (as `other`).
  """
  @spec breakdown() :: breakdown()
  def breakdown do
    sums =
      from(f in MediaFile,
        join: p in LibraryPath,
        on: p.id == f.library_path_id,
        where: is_nil(f.trashed_at),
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
  paths, or `:unknown` when there are none or any one cannot be measured.

  `stat_fun` defaults to `DiskSpace.stat/1` and `paths` to the enabled library
  paths; both are arguments so tests need no real volumes.
  """
  @spec capacity((Path.t() -> {:ok, map()} | {:error, term()}), [LibraryPath.t()] | nil) ::
          {:ok, %{total: non_neg_integer(), free: non_neg_integer()}} | :unknown
  def capacity(stat_fun \\ &DiskSpace.stat/1, paths \\ nil) do
    local =
      (paths || Settings.list_library_paths())
      |> Enum.map(& &1.path)
      |> Enum.reject(&(is_nil(&1) or Location.s3_path?(&1)))

    stats = Enum.map(local, stat_fun)

    cond do
      local == [] ->
        :unknown

      Enum.any?(stats, &match?({:error, _}, &1)) ->
        :unknown

      true ->
        volumes = stats |> Enum.map(fn {:ok, v} -> v end) |> Enum.uniq_by(&{&1.source, &1.mount})

        {:ok,
         %{
           total: volumes |> Enum.map(& &1.total) |> Enum.sum(),
           free: volumes |> Enum.map(& &1.free) |> Enum.sum()
         }}
    end
  end

  defp to_integer(nil), do: 0
  defp to_integer(%Decimal{} = d), do: Decimal.to_integer(d)
  defp to_integer(n) when is_integer(n), do: n
  defp to_integer(n) when is_float(n), do: trunc(n)
end
