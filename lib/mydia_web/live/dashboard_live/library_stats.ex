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

  alias Mydia.Downloads
  alias Mydia.Downloads.ActivitySummary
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
    |> assign(:download_activity, %ActivitySummary{})
    |> assign(:download_refresh_ref, nil)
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
    |> refresh_downloads()
  end

  # A burst of {:download_updated, _} broadcasts refreshes the tile once.
  @refresh_throttle_ms 3_000
  # While something downloads, the tile ticks this often with no broadcast.
  @active_tick_ms 5_000

  @doc """
  Reads the Downloads tile's numbers from the client status cache and, while
  anything is active, schedules the next tick.
  """
  def refresh_downloads(socket) do
    summary = Downloads.activity_summary()

    # A reload (Reset in Edit Home) arrives while a tick is pending; cancel it
    # so each reload does not start a second polling chain.
    if ref = socket.assigns[:download_refresh_ref], do: Process.cancel_timer(ref)

    socket
    |> assign(:download_activity, summary)
    |> assign(:download_refresh_ref, nil)
    |> then(fn s -> if summary.active > 0, do: schedule(s, @active_tick_ms), else: s end)
  end

  @doc "Handles a download broadcast: one refresh per throttle window."
  def download_updated(%{assigns: %{download_refresh_ref: ref}} = socket) when ref != nil,
    do: socket

  def download_updated(socket), do: schedule(socket, @refresh_throttle_ms)

  defp schedule(%{assigns: %{download_refresh_ref: ref}} = socket, _ms) when ref != nil,
    do: socket

  defp schedule(socket, ms) do
    ref = Process.send_after(self(), :refresh_download_activity, ms)
    assign(socket, :download_refresh_ref, ref)
  end

  @doc "Stores the capacity task's result; a crashed task means unknown."
  def put_capacity(socket, {:ok, result}), do: assign(socket, :storage_capacity, result)
  def put_capacity(socket, {:exit, _reason}), do: assign(socket, :storage_capacity, :unknown)
end
