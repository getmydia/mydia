defmodule Mydia.Media.Calendar do
  @moduledoc """
  Calendar queries: episodes by air date and movies by release date.

  Every entry carries `monitored` and a `status`. Status is relative to a
  `today` the caller supplies, because "aired" depends on the viewer's time
  zone; only the legacy `list_episodes_by_air_date/4` and
  `list_movies_by_release_date/4` wrappers fall back to `Date.utc_today/0`.
  """

  import Ecto.Query, warn: false
  alias Mydia.Repo
  alias Mydia.Accounts.Scope
  alias Mydia.Downloads.{Download, Queries}
  alias Mydia.Library.{MediaFile, MediaFileEpisode}
  alias Mydia.Media.{Episode, MediaItem, MinimumAvailability, Restrictions}
  alias Mydia.Media.Posters
  alias Mydia.Media.Structs.CalendarEntry
  alias Mydia.Metadata.Access, as: MetadataAccess

  @missing_cap 200
  @missing_window_days 30

  @type entry_type :: :all | :movie | :tv_show

  ## Calendar

  @doc """
  Returns calendar entries (episodes and movies) dated within `range`.

  Sorted by air date, then by show or movie title.

  ## Options
    - `:today` (required) - the viewer's current date, used for `status`
    - `:type` - `:all` (default), `:movie` or `:tv_show`; the other kind's
      query is not run at all
    - `:monitored_only` - when true, drops unmonitored items in SQL
      (default false)
  """
  @spec list_entries(Scope.t(), Date.Range.t(), keyword()) :: [CalendarEntry.t()]
  def list_entries(%Scope{} = scope, %Date.Range{} = range, opts) do
    today = Keyword.fetch!(opts, :today)
    type = Keyword.get(opts, :type, :all)
    monitored_only = Keyword.get(opts, :monitored_only, false)

    episodes =
      if type in [:all, :tv_show],
        do: episode_entries(scope, range, monitored_only, today),
        else: []

    movies =
      if type in [:all, :movie],
        do: scope |> movie_rows(range, monitored_only) |> Enum.map(&movie_entry(&1, today)),
        else: []

    Enum.sort_by(episodes ++ movies, &sort_key/1)
  end

  @doc """
  Monitored entries that aired in the last #{@missing_window_days} days
  (`today - #{@missing_window_days}` through `today - 1`) and are still
  `:missing`, oldest first.

  A movie that has not reached its Minimum Availability on `today` (see
  `Mydia.Media.MinimumAvailability`) is not missing yet: automatic search is
  still waiting for it, so it is left out.

  Returns at most #{@missing_cap} entries, together with the total number that
  qualified.
  """
  @spec list_missing(Scope.t(), Date.t()) :: {[CalendarEntry.t()], non_neg_integer()}
  def list_missing(%Scope{} = scope, %Date{} = today) do
    range = Date.range(Date.add(today, -@missing_window_days), Date.add(today, -1))
    global = MinimumAvailability.global_level()

    movies =
      scope
      |> movie_rows(range, true)
      |> Enum.filter(&MinimumAvailability.status(&1.item, global, today).available?)
      |> Enum.map(&movie_entry(&1, today))

    missing =
      (episode_entries(scope, range, true, today) ++ movies)
      |> Enum.sort_by(&sort_key/1)
      |> Enum.filter(&(&1.monitored and &1.status == :missing))

    {Enum.take(missing, @missing_cap), length(missing)}
  end

  @doc """
  Returns episodes with air dates in the specified date range.
  Only returns episodes for monitored media items by default.

  ## Options
    - `:monitored` - Filter by media item monitored status (default: true, nil for all)
    - `:today` - the date `status` is computed against (default: `Date.utc_today/0`)
  """
  @spec list_episodes_by_air_date(Scope.t(), Date.t(), Date.t(), keyword()) :: [CalendarEntry.t()]
  def list_episodes_by_air_date(%Scope{} = scope, start_date, end_date, opts \\ []) do
    today = Keyword.get(opts, :today, Date.utc_today())

    scope
    |> episode_query(Date.range(start_date, end_date, 1))
    |> filter_show_monitored(Keyword.get(opts, :monitored, true))
    |> Repo.all()
    |> Enum.map(&episode_entry(&1, today))
  end

  @doc """
  Returns monitored movies with release dates in the specified date range from metadata.
  Movies must have a release_date in their metadata field.

  ## Options
    - `:monitored` - Filter by monitored status (default: true, nil for all)
    - `:today` - the date `status` is computed against (default: `Date.utc_today/0`)
  """
  @spec list_movies_by_release_date(Scope.t(), Date.t(), Date.t(), keyword()) :: [
          CalendarEntry.t()
        ]
  def list_movies_by_release_date(%Scope{} = scope, start_date, end_date, opts \\ []) do
    today = Keyword.get(opts, :today, Date.utc_today())

    scope
    |> movie_query(Date.range(start_date, end_date, 1))
    |> filter_show_monitored(Keyword.get(opts, :monitored, true))
    |> Repo.all()
    |> Enum.map(&movie_entry(&1, today))
  end

  ## Queries

  defp episode_entries(scope, range, monitored_only, today) do
    scope
    |> episode_query(range)
    |> maybe_monitored_episodes(monitored_only)
    |> Repo.all()
    |> Enum.map(&episode_entry(&1, today))
  end

  # Raw rows, each carrying the full `MediaItem` under `:item`.
  defp movie_rows(scope, range, monitored_only) do
    scope
    |> movie_query(range)
    |> maybe_monitored_movies(monitored_only)
    |> Repo.all()
  end

  # Rooted at Episode as `:episode`, with the show bound as `:item`.
  defp episode_query(scope, %Date.Range{first: first, last: last}) do
    # A multi-episode file (S01E09E10) names only its primary episode in
    # `media_files.episode_id`; the trailing episode is linked solely through
    # `media_file_episodes` (see lib/mydia/media/README.md, "One file can cover
    # several episodes"). Checking both keeps that trailing episode out of the
    # Missing list while its content is on disk.
    primary_file =
      from(mf in MediaFile.versions(),
        where: mf.episode_id == parent_as(:episode).id,
        select: 1
      )

    linked_file =
      from(mfe in MediaFileEpisode,
        join: mf in ^MediaFile.versions(),
        on: mf.id == mfe.media_file_id,
        where: mfe.episode_id == parent_as(:episode).id,
        select: 1
      )

    in_flight =
      from(d in Download, where: d.episode_id == parent_as(:episode).id, select: 1)
      |> Queries.in_flight()

    from(e in Episode, as: :episode)
    |> join(:inner, [e], m in MediaItem, as: :item, on: e.media_item_id == m.id)
    |> where([e], not is_nil(e.air_date) and e.air_date >= ^first and e.air_date <= ^last)
    |> Restrictions.apply_to_episodes(scope)
    |> select([e, item: m], %{
      id: e.id,
      air_date: e.air_date,
      title: e.title,
      season_number: e.season_number,
      episode_number: e.episode_number,
      metadata: e.metadata,
      episode_monitored: e.monitored,
      show: m,
      has_files: exists(primary_file) or exists(linked_file),
      has_downloads: exists(in_flight)
    })
    |> order_by([e, item: m], asc: e.air_date, asc: m.title)
  end

  # Rooted at MediaItem as `:item`.
  defp movie_query(scope, %Date.Range{first: first, last: last}) do
    has_file =
      from(mf in MediaFile.versions(),
        where: mf.media_item_id == parent_as(:item).id,
        select: 1
      )

    in_flight =
      from(d in Download, where: d.media_item_id == parent_as(:item).id, select: 1)
      |> Queries.in_flight()

    from(m in MediaItem, as: :item)
    |> Restrictions.apply(scope)
    |> where([item: m], m.type == "movie")
    |> where(^Mydia.DB.json_date_between(:metadata, "$.release_date", first, last))
    |> select([item: m], %{
      item: m,
      has_files: exists(has_file),
      has_downloads: exists(in_flight)
    })
    |> order_by([item: m], asc: m.title)
  end

  defp maybe_monitored_episodes(query, true),
    do: where(query, [episode: e, item: m], e.monitored and m.monitored)

  defp maybe_monitored_episodes(query, _), do: query

  defp maybe_monitored_movies(query, true), do: where(query, [item: m], m.monitored)
  defp maybe_monitored_movies(query, _), do: query

  # The legacy wrappers' `:monitored` option filters on the show or movie only.
  defp filter_show_monitored(query, nil), do: query

  defp filter_show_monitored(query, monitored),
    do: where(query, [item: m], m.monitored == ^monitored)

  ## Entries

  defp episode_entry(row, today) do
    has_files = sql_bool(row.has_files)
    has_downloads = sql_bool(row.has_downloads)

    CalendarEntry.new_episode(
      id: row.id,
      air_date: row.air_date,
      title: row.title,
      season_number: row.season_number,
      episode_number: row.episode_number,
      media_item_id: row.show.id,
      media_item_title: row.show.title,
      media_item_type: row.show.type,
      has_files: has_files,
      has_downloads: has_downloads,
      monitored: row.episode_monitored == true and row.show.monitored == true,
      status: status(has_files, has_downloads, row.air_date, today),
      poster_path: Posters.effective_path(row.show),
      backdrop_path: row.show.metadata && row.show.metadata.backdrop_path,
      still_path: MetadataAccess.get(row.metadata, :still_path)
    )
  end

  defp movie_entry(%{item: item} = row, today) do
    air_date = item.metadata.release_date
    has_files = sql_bool(row.has_files)
    has_downloads = sql_bool(row.has_downloads)

    CalendarEntry.new_movie(
      id: item.id,
      air_date: air_date,
      title: item.title,
      media_item_id: item.id,
      media_item_title: item.title,
      media_item_type: item.type,
      has_files: has_files,
      has_downloads: has_downloads,
      monitored: item.monitored == true,
      status: status(has_files, has_downloads, air_date, today),
      poster_path: Posters.effective_path(item),
      backdrop_path: item.metadata.backdrop_path
    )
  end

  # An untyped EXISTS comes back as 0/1 on SQLite and as a boolean on
  # PostgreSQL. Ecto's `type/2` cannot wrap `exists/1`, so normalize here.
  defp sql_bool(value), do: value in [true, 1]

  # Priority order: a file on disk wins, then a future date, then an in-flight
  # download. Anything else that has aired (today included) is missing.
  defp status(true, _has_downloads, _air_date, _today), do: :downloaded

  defp status(_has_files, has_downloads, air_date, today) do
    cond do
      Date.after?(air_date, today) -> :upcoming
      has_downloads -> :downloading
      true -> :missing
    end
  end

  # Movies carry nil season and episode numbers, which sort after integers.
  defp sort_key(%CalendarEntry{} = entry) do
    {Date.to_gregorian_days(entry.air_date), entry.media_item_title, entry.season_number,
     entry.episode_number}
  end
end
