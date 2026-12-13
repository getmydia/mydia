defmodule MydiaWeb.CalendarLive.Index do
  @moduledoc """
  The release calendar: an agenda (default), a week and a month view.

  All state lives in the URL (`view`, `date`, `type`, `monitored`, `days`),
  so navigation is `patch` links and the filter form only patches. Missing or
  malformed params fall back to defaults and are omitted from generated links.
  `today` comes from the viewer's time zone, never UTC.
  """

  use MydiaWeb, :live_view

  import MydiaWeb.CalendarLive.Components
  import MydiaWeb.CalendarLive.AgendaComponents
  import MydiaWeb.CalendarLive.GridComponents

  alias Mydia.Accounts
  alias Mydia.Accounts.UserPreference
  alias Mydia.Media
  alias MydiaWeb.CalendarLive.Range, as: CalRange

  require Logger

  @views %{"agenda" => :agenda, "week" => :week, "month" => :month}
  @types %{"all" => :all, "movie" => :movie, "tv_show" => :tv_show}
  @days_step 14
  @days_max 56

  @impl true
  def mount(_params, _session, socket) do
    if connected?(socket) do
      Phoenix.PubSub.subscribe(Mydia.PubSub, "downloads")
    end

    today = socket.assigns.time_display.time_zone |> DateTime.now!() |> DateTime.to_date()

    {:ok,
     socket
     |> assign(:page_title, gettext("Calendar"))
     |> assign(:today, today)
     |> assign(:week_start, week_start(socket))}
  end

  @impl true
  def handle_params(params, _url, socket) do
    state = parse_params(params, socket.assigns.today)
    socket = assign(socket, state)
    range = visible_range(socket.assigns)

    entries =
      Media.list_calendar_entries(socket.assigns.current_scope, range,
        type: state.type,
        monitored_only: state.monitored_only,
        today: socket.assigns.today
      )

    {:noreply,
     socket
     |> assign(:range, range)
     |> assign(:entries, entries)
     |> assign(:entries_by_date, Enum.group_by(entries, & &1.air_date))}
  end

  @impl true
  def handle_event("filter", params, socket) do
    path =
      calendar_path(socket.assigns,
        type: parse_type(params["type"]),
        monitored_only: parse_monitored(params["monitored"])
      )

    {:noreply, push_patch(socket, to: path)}
  end

  @impl true
  def handle_info({:download_updated, _download_id}, socket) do
    # Just trigger a re-render to update the downloads counter in the sidebar
    # The counter will be recalculated when the layout renders
    {:noreply, socket}
  end

  # Grab outcomes are broadcast on the "downloads" topic and handled by
  # MediaLive.Show, which owns the manual-search UI. Ignore them quietly here
  # so the catch-all below keeps meaning "genuinely unexpected message".
  def handle_info({:grab_completed, _payload}, socket), do: {:noreply, socket}
  def handle_info({:grab_failed, _payload}, socket), do: {:noreply, socket}
  def handle_info({:grab_duplicate, _payload}, socket), do: {:noreply, socket}

  def handle_info(msg, socket) do
    # Catch-all for unhandled messages to prevent crashes
    Logger.warning("Unhandled message in CalendarLive.Index: #{inspect(msg)}")
    {:noreply, socket}
  end

  ## URL state

  defp parse_params(params, today) do
    %{
      view: Map.get(@views, params["view"], :agenda),
      date: parse_date(params["date"], today),
      type: parse_type(params["type"]),
      monitored_only: parse_monitored(params["monitored"]),
      days: parse_days(params["days"])
    }
  end

  defp parse_date(value, today) when is_binary(value) do
    case Date.from_iso8601(value) do
      {:ok, date} -> date
      {:error, _} -> today
    end
  end

  defp parse_date(_value, today), do: today

  defp parse_type(value), do: Map.get(@types, value, :all)

  defp parse_monitored(value), do: value in ["1", "true"]

  # A multiple of 14 between 14 and 56; anything else rounds down into range.
  defp parse_days(value) when is_binary(value) do
    case Integer.parse(value) do
      {days, ""} -> days |> div(@days_step) |> Kernel.*(@days_step) |> clamp_days()
      _ -> @days_step
    end
  end

  defp parse_days(_value), do: @days_step

  defp clamp_days(days), do: days |> max(@days_step) |> min(@days_max)

  # The path for the current state with `overrides` applied. Values equal to
  # their default are left out, so `/calendar` is the agenda for today.
  defp calendar_path(assigns, overrides) do
    state =
      assigns
      |> Map.take([:view, :date, :type, :monitored_only, :days])
      |> Map.merge(Map.new(overrides))

    params =
      Enum.reject(
        [
          view: state.view != :agenda && Atom.to_string(state.view),
          date: state.date != assigns.today && Date.to_iso8601(state.date),
          type: state.type != :all && Atom.to_string(state.type),
          monitored: state.monitored_only && "1",
          days: state.days != @days_step && state.days
        ],
        fn {_key, value} -> value == false end
      )

    case params do
      [] -> ~p"/calendar"
      params -> ~p"/calendar?#{params}"
    end
  end

  defp visible_range(%{view: :agenda, date: date, days: days}), do: CalRange.agenda(date, days)

  defp visible_range(%{view: :week, date: date, week_start: week_start}),
    do: CalRange.week(date, week_start)

  defp visible_range(%{view: :month, date: date, week_start: week_start}),
    do: CalRange.month_grid(date, week_start).range

  defp week_start(socket) do
    pref =
      case socket.assigns do
        %{current_user: %Accounts.User{} = user} -> Accounts.get_user_preference!(user)
        _ -> nil
      end

    UserPreference.resolve_week_start(pref, socket.assigns.locale)
  end

  ## Template helpers

  defp view_paths(assigns) do
    Map.new([:agenda, :week, :month], &{&1, calendar_path(assigns, view: &1)})
  end

  defp step_path(assigns, direction) do
    calendar_path(assigns, date: CalRange.step(assigns.view, assigns.date, direction))
  end

  defp load_more_path(%{view: :agenda, days: days} = assigns) when days < @days_max do
    calendar_path(assigns, days: days + @days_step)
  end

  defp load_more_path(_assigns), do: nil

  defp day_path_fun(assigns), do: &calendar_path(assigns, view: :agenda, date: &1)

  defp period_title(%{view: :month, date: date}) do
    date |> MydiaWeb.DateNames.month_year() |> capitalize_first()
  end

  defp period_title(%{range: range}) do
    "#{MydiaWeb.DateNames.short_date_unpadded(range.first)} - " <>
      MydiaWeb.DateNames.short_date_unpadded(range.last)
  end

  # The month days only: the grid's padding days belong to other months.
  defp month_days(date), do: Date.range(Date.beginning_of_month(date), Date.end_of_month(date))

  # Spanish and Portuguese month names are lowercase inside a date, but this
  # one is a standalone heading.
  defp capitalize_first(<<first::utf8, rest::binary>>), do: String.upcase(<<first::utf8>>) <> rest
  defp capitalize_first(""), do: ""
end
