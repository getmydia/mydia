defmodule MydiaWeb.CalendarLive.MissingComponents do
  @moduledoc """
  The agenda's "Missing" card: monitored items that aired in the last 30 days
  and still have no files, each with a Search button, plus "Search all
  missing". The server decides what is listed and what gets queued; the
  buttons only name a `{type, id}` pair.

  The card starts open; `JS.ignore_attributes/1` keeps a user's collapse from
  being undone by the static `open` on every patch.
  """

  use MydiaWeb, :html

  import MydiaWeb.CalendarLive.Components

  alias Mydia.Media.Structs.CalendarEntry

  attr :missing, :list, required: true, doc: "CalendarEntry structs, oldest first"
  attr :total, :integer, required: true, doc: "all missing items, listed or not"
  attr :queued, MapSet, required: true, doc: "{type, id} pairs already queued"

  def missing_section(assigns) do
    ~H"""
    <details
      id="calendar-missing"
      class="collapse collapse-arrow bg-base-200 border border-base-content/10"
      open
      phx-mounted={JS.ignore_attributes(["open"])}
    >
      <summary class="collapse-title font-semibold flex items-center gap-2">
        <.icon name="hero-exclamation-triangle" class="size-5 text-error" />
        {pgettext("download", "Missing")}
        <span class="badge badge-sm badge-error badge-soft">{@total}</span>
      </summary>
      <div class="collapse-content flex flex-col gap-2">
        <div class="flex items-center justify-between gap-2">
          <p class="text-sm text-base-content/70">
            {gettext("Aired in the last 30 days, monitored, and not downloaded.")}
          </p>
          <button
            id="missing-search-all"
            type="button"
            class="btn btn-sm btn-primary gap-1.5"
            phx-click="search_all_missing"
          >
            <.icon name="hero-magnifying-glass" class="size-4" />
            {gettext("Search all missing")}
          </button>
        </div>

        <ul class="flex flex-col divide-y divide-base-content/10">
          <li
            :for={entry <- @missing}
            id={"missing-#{entry.type}-#{entry.id}"}
            class="flex items-center gap-3 py-2"
          >
            <.thumb entry={entry} class="w-24 rounded-md" icon_class="size-5" />
            <div class="min-w-0 flex-1">
              <.link
                navigate={~p"/media/#{entry.media_item_id}"}
                class="font-medium truncate block hover:underline"
              >
                {entry.media_item_title}
              </.link>
              <p class="text-sm text-base-content/70 truncate">
                {subtitle(entry)} - {MydiaWeb.DateNames.short_date_unpadded(entry.air_date)}
              </p>
            </div>
            <%!-- A queued row keeps a working button: the job can still find
                  nothing, and re-sending is safe because Oban's uniqueness
                  folds repeats within a minute into the queued job. --%>
            <span
              :if={MapSet.member?(@queued, key(entry))}
              id={"missing-queued-#{entry.type}-#{entry.id}"}
              class="badge badge-soft badge-info badge-sm shrink-0 gap-1"
            >
              <.icon name="hero-check" class="size-3.5" />
              {gettext("Queued")}
            </span>
            <button
              id={"missing-search-#{entry.type}-#{entry.id}"}
              type="button"
              class="btn btn-sm shrink-0 gap-1.5 border-base-content/20"
              phx-click="search_missing"
              phx-value-type={entry.type}
              phx-value-id={entry.id}
            >
              <%= if MapSet.member?(@queued, key(entry)) do %>
                <.icon name="hero-arrow-path" class="size-4" />
                {gettext("Search again")}
              <% else %>
                <.icon name="hero-magnifying-glass" class="size-4" />
                {gettext("Search")}
              <% end %>
            </button>
          </li>
        </ul>

        <p :if={@total > length(@missing)} id="missing-overflow" class="text-sm text-base-content/70">
          {gettext("Showing %{shown} of %{total} missing items.",
            shown: length(@missing),
            total: @total
          )}
        </p>
      </div>
    </details>
    """
  end

  defp key(%CalendarEntry{type: type, id: id}), do: {type, id}
end
