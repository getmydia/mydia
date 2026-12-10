defmodule MydiaWeb.DashboardLive.LibraryStats do
  @moduledoc """
  Loads the data behind Home's four stat tiles.

  Counts and the storage breakdown are database queries and load with the
  widget. Storage capacity shells out to `df` once per library volume, and a
  network mount can take seconds to answer, so it loads in `start_async/3`
  after mount: the tile renders usage first and gains its Free segment when
  the measurement arrives.
  """

  import Phoenix.Component, only: [assign: 3]
  import Phoenix.LiveView, only: [start_async: 3]

  alias Mydia.Downloads.BuiltIn.DiskSpace
  alias Mydia.Library
  alias Mydia.Media

  @week_seconds 7 * 24 * 60 * 60

  @doc "Assigns the values the tiles render before `load/1` runs."
  def init(socket) do
    socket
    |> assign(:movie_count, 0)
    |> assign(:tv_show_count, 0)
    |> assign(:movies_added_week, 0)
    |> assign(:tv_added_week, 0)
    |> assign(:episode_count, 0)
    |> assign(:storage_breakdown, %{movies: 0, tv: 0, other: 0, total: 0})
    |> assign(:storage_capacity, nil)
  end

  @doc "Loads the counts and breakdown and starts the capacity measurement."
  def load(socket) do
    scope = socket.assigns.current_scope
    opts = MydiaWeb.Live.UserAuth.exclude_opts(socket)
    since = DateTime.add(DateTime.utc_now(), -@week_seconds, :second)
    # Read here, in the LiveView process, so a test's override reaches the task.
    stat_fun = Application.get_env(:mydia, :storage_stat_fun, &DiskSpace.stat/1)

    socket
    |> assign(:movie_count, Media.count_movies(scope, opts))
    |> assign(:tv_show_count, Media.count_tv_shows(scope, opts))
    |> assign(:movies_added_week, Media.count_added_since(scope, "movie", since, opts))
    |> assign(:tv_added_week, Media.count_added_since(scope, "tv_show", since, opts))
    |> assign(:episode_count, Media.count_downloaded_episodes(scope, opts))
    |> assign(:storage_breakdown, Library.storage_breakdown())
    |> start_async(:storage_capacity, fn -> Library.storage_capacity(stat_fun) end)
  end

  @doc "Stores the capacity task's result; a crashed task means unknown."
  def put_capacity(socket, {:ok, result}), do: assign(socket, :storage_capacity, result)
  def put_capacity(socket, {:exit, _reason}), do: assign(socket, :storage_capacity, :unknown)
end
