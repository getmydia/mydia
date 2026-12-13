defmodule MydiaWeb.CalendarLive.GridComponents do
  @moduledoc """
  The week and month grids. Both are desktop-only (`md` and up); below that
  the page renders `MydiaWeb.CalendarLive.AgendaComponents.agenda/1` for the
  same period instead.
  """

  use MydiaWeb, :html

  import MydiaWeb.CalendarLive.Components

  alias Mydia.Media.Structs.CalendarEntry

  @month_cell_limit 3

  attr :range, Date.Range, required: true
  attr :entries_by_date, :map, required: true
  attr :today, Date, required: true

  @doc "Seven columns, one per day, each item a small card with artwork."
  def week_grid(assigns) do
    ~H"""
    <div id="calendar-week" class="hidden md:grid grid-cols-7 gap-2">
      <div
        :for={date <- @range}
        id={"week-day-#{Date.to_iso8601(date)}"}
        class={[
          "flex flex-col gap-2 rounded-box border p-2 min-h-64",
          date == @today && "border-primary bg-primary/5",
          date != @today && "border-base-content/10 bg-base-200/40"
        ]}
      >
        <div class="flex items-baseline justify-between px-1">
          <span class="text-xs font-medium uppercase tracking-wide text-base-content/60">
            {short_weekday(date)}
          </span>
          <span class={[
            "grid place-items-center size-8 rounded-full text-sm font-bold tabular-nums",
            date == @today && "bg-primary text-primary-content"
          ]}>
            {date.day}
          </span>
        </div>
        <.week_item :for={entry <- Map.get(@entries_by_date, date, [])} entry={entry} />
      </div>
    </div>
    """
  end

  attr :entry, CalendarEntry, required: true

  defp week_item(assigns) do
    ~H"""
    <.link
      navigate={~p"/media/#{@entry.media_item_id}"}
      id={item_dom_id("cal", @entry)}
      data-status={@entry.status}
      data-monitored={to_string(@entry.monitored)}
      title={@entry.media_item_title}
      class={[
        "group flex flex-col overflow-hidden rounded-lg bg-base-100 shadow-sm",
        "ring-1 ring-base-content/10 transition duration-150 hover:-translate-y-0.5 hover:shadow-md",
        item_class(@entry)
      ]}
    >
      <div class="relative">
        <.thumb entry={@entry} class="w-full" icon_class="size-5" />
        <.status_dot
          status={@entry.status}
          class="absolute top-1.5 right-1.5 ring-2 ring-base-100"
          labelled
        />
      </div>
      <div class="p-1.5 min-w-0">
        <p class="text-xs font-semibold truncate group-hover:text-primary transition-colors">
          {@entry.media_item_title}
        </p>
        <p class="text-xs text-base-content/60 truncate">
          {episode_code(@entry) || gettext("Movie")}
        </p>
      </div>
    </.link>
    """
  end

  attr :grid, :map, required: true, doc: "the result of `Range.month_grid/2`"
  attr :entries_by_date, :map, required: true
  attr :today, Date, required: true
  attr :day_path, :any, required: true, doc: "fn date -> agenda patch path for that date"

  @doc """
  The month as whole weeks. Dates outside the month are dimmed. A day with
  more than #{@month_cell_limit} items shows the first #{@month_cell_limit}
  and a dropdown (`#month-more-<iso>`) listing all of them; only the dropdown
  copies carry the `cal-*` ids, so ids stay unique.
  """
  def month_grid(assigns) do
    assigns = assign(assigns, :limit, @month_cell_limit)

    ~H"""
    <div id="calendar-month" class="hidden md:block">
      <div class="grid grid-cols-7 gap-1.5 mb-1.5">
        <div
          :for={date <- List.first(@grid.weeks)}
          class="text-center text-xs font-medium uppercase tracking-wide text-base-content/60 py-1"
        >
          {short_weekday(date)}
        </div>
      </div>
      <div class="grid grid-cols-7 gap-1.5">
        <%= for week <- @grid.weeks, {date, col} <- Enum.with_index(week) do %>
          <.month_cell
            date={date}
            col={col}
            entries={Map.get(@entries_by_date, date, [])}
            today={@today}
            in_month?={{date.year, date.month} == @grid.month}
            day_path={@day_path.(date)}
            limit={@limit}
          />
        <% end %>
      </div>
    </div>
    """
  end

  attr :date, Date, required: true
  attr :col, :integer, required: true
  attr :entries, :list, required: true
  attr :today, Date, required: true
  attr :in_month?, :boolean, required: true
  attr :day_path, :string, required: true
  attr :limit, :integer, required: true

  defp month_cell(assigns) do
    assigns =
      assigns
      |> assign(:iso, Date.to_iso8601(assigns.date))
      |> assign(:overflow?, length(assigns.entries) > assigns.limit)

    ~H"""
    <div
      id={"month-day-#{@iso}"}
      class={[
        "flex flex-col gap-1 rounded-box border p-1.5 min-h-28 transition-colors",
        @date == @today && "border-primary bg-primary/5",
        @date != @today && "border-base-content/10",
        @date != @today && @in_month? && "bg-base-200/40",
        !@in_month? && "opacity-50"
      ]}
    >
      <.link
        id={"month-day-link-#{@iso}"}
        patch={@day_path}
        class={[
          "self-start grid place-items-center size-7 rounded-full text-sm font-semibold tabular-nums",
          "transition-colors",
          @date == @today && "bg-primary text-primary-content",
          @date != @today && "hover:bg-base-300"
        ]}
        aria-label={MydiaWeb.DateNames.weekday_month_day(@date)}
      >
        {@date.day}
      </.link>

      <.month_item
        :for={entry <- Enum.take(@entries, @limit)}
        entry={entry}
        id={!@overflow? && item_dom_id("cal", entry)}
      />

      <div :if={@overflow?} class={["dropdown", @col >= 4 && "dropdown-end"]}>
        <div
          tabindex="0"
          role="button"
          class="btn btn-xs btn-block justify-start border-base-content/20 dark:hover:bg-base-300"
        >
          {gettext("+%{count} more", count: length(@entries) - @limit)}
        </div>
        <ul
          id={"month-more-#{@iso}"}
          tabindex="0"
          class="dropdown-content menu z-20 mt-1 w-72 rounded-box bg-base-100 p-2 shadow-lg ring-1 ring-base-content/10"
        >
          <li class="menu-title">{MydiaWeb.DateNames.weekday_month_day(@date)}</li>
          <li :for={entry <- @entries}>
            <.month_item entry={entry} id={item_dom_id("cal", entry)} />
          </li>
        </ul>
      </div>
    </div>
    """
  end

  attr :entry, CalendarEntry, required: true
  attr :id, :any, required: true, doc: "nil for a preview copy whose canonical id lives elsewhere"

  defp month_item(assigns) do
    ~H"""
    <.link
      navigate={~p"/media/#{@entry.media_item_id}"}
      id={@id}
      data-status={@entry.status}
      data-monitored={to_string(@entry.monitored)}
      title={@entry.media_item_title}
      class={[
        "flex items-center gap-1.5 rounded-md px-1 py-0.5 text-xs min-w-0",
        "transition-colors hover:bg-base-300",
        item_class(@entry)
      ]}
    >
      <.status_dot status={@entry.status} labelled />
      <span class="truncate">
        <span :if={episode_code(@entry)} class="font-semibold">{episode_code(@entry)}</span>
        {@entry.media_item_title}
      </span>
    </.link>
    """
  end
end
