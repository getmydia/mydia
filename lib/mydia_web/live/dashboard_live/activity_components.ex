defmodule MydiaWeb.DashboardLive.ActivityComponents do
  @moduledoc "The Home \"Your Activity\" widget: recently aired and coming soon episodes."
  use MydiaWeb, :html

  import MydiaWeb.DashboardLive.Text, only: [episode_line: 1]

  attr :id, :string, required: true
  attr :icon, :string, required: true
  attr :title, :string, required: true
  attr :episodes, :list, required: true
  attr :show_file_status, :boolean, default: false

  # The list scrolls past about four rows. A full season airing on one day
  # would otherwise stretch both tiles, and the shorter one with it.
  def activity_card(assigns) do
    ~H"""
    <div id={@id} class="card bg-base-100 shadow-sm">
      <div class="card-body">
        <h3 class="card-title text-base font-semibold">
          <.icon name={@icon} class="w-5 h-5" /> {@title}
        </h3>
        <ul
          id={"#{@id}-list"}
          class="space-y-2 max-h-80 overflow-y-auto overscroll-contain -mx-2 px-2"
        >
          <li :for={episode <- @episodes} id={"#{@id}-episode-#{episode.id}"}>
            <.link
              navigate={~p"/media/#{episode.media_item_id}"}
              class="flex items-start gap-3 p-2 rounded hover:bg-base-200 focus-visible:bg-base-200 transition-colors"
            >
              <div class="flex-1 min-w-0">
                <p class="font-medium text-sm truncate">{episode.media_item_title}</p>
                <p class="text-xs text-base-content/70">{episode_line(episode)}</p>
                <p class="text-xs text-base-content/50">
                  {MydiaWeb.DateNames.short_date(episode.air_date)}
                </p>
              </div>
              <%= if @show_file_status do %>
                <%= if episode.has_files do %>
                  <.icon name="hero-check-circle" class="w-5 h-5 text-success flex-shrink-0" />
                <% else %>
                  <.icon name="hero-arrow-down-tray" class="w-5 h-5 text-warning flex-shrink-0" />
                <% end %>
              <% end %>
            </.link>
          </li>
        </ul>
      </div>
    </div>
    """
  end
end
