defmodule MydiaWeb.CalendarLive.AgendaComponents do
  @moduledoc """
  The agenda list: one group per day with entries (plus today), each item a
  row with 16:9 artwork. It is the agenda view itself and also the layout
  the week and month views fall back to below `md`.

  The fallback copies sit in the DOM next to the desktop grid, so every id
  here is built from the `id`, `day_id_prefix` and `item_id_prefix` attrs and
  the fallback passes different ones.
  """

  use MydiaWeb, :html

  import MydiaWeb.CalendarLive.Components

  alias Mydia.Media.Structs.CalendarEntry

  attr :id, :string, required: true
  attr :range, Date.Range, required: true
  attr :entries_by_date, :map, required: true
  attr :today, Date, required: true
  attr :day_id_prefix, :string, default: "agenda-day"
  attr :item_id_prefix, :string, default: "cal"
  attr :empty_id, :string, default: "calendar-empty"
  attr :load_more_path, :string, default: nil, doc: "nil hides the load-more link"
  attr :class, :any, default: nil

  def agenda(assigns) do
    assigns = assign(assigns, :dates, visible_dates(assigns))

    ~H"""
    <div id={@id} class={["flex flex-col", @class]}>
      <%= if Enum.empty?(@dates) or not has_entries?(@entries_by_date, @range) do %>
        <div id={@empty_id} class="flex flex-col items-center justify-center text-center py-16 gap-2">
          <div class="rounded-full bg-base-200 p-4 mb-2">
            <.icon name="hero-calendar" class="size-10 text-base-content/40" />
          </div>
          <h3 class="text-lg font-semibold text-base-content/80">
            {gettext("Nothing scheduled")}
          </h3>
          <p class="text-sm text-base-content/60 max-w-sm">
            {gettext("No episodes or movies are dated in this period. Try another range or filter.")}
          </p>
        </div>
      <% else %>
        <section
          :for={date <- @dates}
          id={"#{@day_id_prefix}-#{Date.to_iso8601(date)}"}
          class="pb-2"
          aria-label={MydiaWeb.DateNames.weekday_month_day(date)}
        >
          <.day_header date={date} today={@today} count={length(day_entries(@entries_by_date, date))} />
          <div class="flex flex-col gap-1 pt-2">
            <.agenda_item
              :for={entry <- day_entries(@entries_by_date, date)}
              entry={entry}
              id={item_dom_id(@item_id_prefix, entry)}
            />
            <p
              :if={day_entries(@entries_by_date, date) == []}
              class="px-2 py-3 text-sm text-base-content/50"
            >
              {gettext("Nothing airing today")}
            </p>
          </div>
        </section>
      <% end %>

      <div :if={@load_more_path} class="flex justify-center pt-4">
        <.link
          id="calendar-load-more"
          patch={@load_more_path}
          class="btn btn-sm border-base-content/20 dark:hover:bg-base-300 gap-1.5"
        >
          <.icon name="hero-chevron-double-down" class="size-4" />
          {gettext("Show two more weeks")}
        </.link>
      </div>
    </div>
    """
  end

  attr :date, Date, required: true
  attr :today, Date, required: true
  attr :count, :integer, required: true

  # Sticky under the mobile header (z-30 at top-0 below lg, sized like the
  # one on the downloads page), and at the top of the page from lg up.
  defp day_header(assigns) do
    assigns = assign(assigns, :today?, assigns.date == assigns.today)

    ~H"""
    <h3 class={[
      "sticky top-[max(4rem,calc(3.5rem+env(safe-area-inset-top,0px)))] lg:top-0 z-10",
      "flex items-center gap-2 py-2 bg-base-100/95 backdrop-blur",
      "border-b border-base-content/10"
    ]}>
      <span class={[
        "grid place-items-center size-9 rounded-full text-sm font-bold tabular-nums",
        @today? && "bg-primary text-primary-content",
        !@today? && "bg-base-200"
      ]}>
        {@date.day}
      </span>
      <span class={["font-semibold", @today? && "text-primary"]}>
        {MydiaWeb.DateNames.weekday_month_day(@date)}
      </span>
      <span :if={@today?} class="badge badge-primary badge-sm">{gettext("Today")}</span>
      <span :if={@count > 0} class="ml-auto text-xs text-base-content/50 tabular-nums">
        {ngettext("%{count} item", "%{count} items", @count)}
      </span>
    </h3>
    """
  end

  attr :entry, CalendarEntry, required: true
  attr :id, :string, required: true

  defp agenda_item(assigns) do
    ~H"""
    <.link
      navigate={~p"/media/#{@entry.media_item_id}"}
      id={@id}
      data-status={@entry.status}
      data-monitored={to_string(@entry.monitored)}
      class={[
        "group flex items-center gap-3 rounded-box p-2 transition-colors duration-150",
        "hover:bg-base-200 focus-visible:bg-base-200",
        item_class(@entry)
      ]}
    >
      <.thumb entry={@entry} class="w-24 sm:w-36 rounded-lg" />
      <div class="min-w-0 flex-1">
        <p class="font-semibold truncate group-hover:text-primary transition-colors">
          {@entry.media_item_title}
        </p>
        <p class="text-sm text-base-content/70 truncate">
          <.icon name={type_icon(@entry)} class="size-3.5 align-[-2px] mr-1 opacity-60" />{subtitle(
            @entry
          )}
        </p>
      </div>
      <.icon
        :if={!@entry.monitored}
        name="hero-eye-slash"
        class="size-4 text-base-content/50 shrink-0"
      />
      <%!-- The labelled badge would squeeze the title on narrow phones. --%>
      <.status_dot status={@entry.status} class="sm:hidden" labelled />
      <span class="hidden sm:inline-flex"><.status_badge status={@entry.status} /></span>
    </.link>
    """
  end

  # Days with entries, plus today when it falls in range so the reader can
  # always find "now".
  defp visible_dates(%{range: range, entries_by_date: by_date, today: today}) do
    Enum.filter(range, &(Map.has_key?(by_date, &1) or &1 == today))
  end

  defp has_entries?(by_date, range), do: Enum.any?(range, &Map.has_key?(by_date, &1))

  defp day_entries(by_date, date), do: Map.get(by_date, date, [])
end
