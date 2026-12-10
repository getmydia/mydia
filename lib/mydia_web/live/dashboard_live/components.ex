defmodule MydiaWeb.DashboardLive.Components do
  @moduledoc """
  Dashboard-only function components.

  The recently-added rail is deliberately separate from
  `MydiaWeb.DiscoverComponents.media_rail/1`. That component is built around
  `trending_card/1`, whose vocabulary is "add to library" and "request media",
  and feeding it owned library content would mean passing dead event props and
  would make any future `trending_card` change a dashboard regression.
  """

  use Phoenix.Component
  use MydiaWeb, :verified_routes
  use Gettext, backend: MydiaWeb.Gettext

  import MydiaWeb.CoreComponents, only: [icon: 1, poster_figure: 1]

  import MydiaWeb.PosterCardComponents,
    only: [poster_card_body: 1, poster_rail: 1, rail_card_class: 1]

  alias MydiaWeb.Live.Helpers.MediaImages

  @doc """
  A horizontally scrolling rail of recently added titles.

  Takes `Mydia.Media.RecentlyAdded.Entry` structs. Renders nothing at all when
  the list is empty, so a fresh install sees no empty placeholder.
  """
  attr :entries, :list, required: true
  attr :id, :string, default: "recently-added-rail"
  attr :title, :string, default: nil, doc: "defaults to the translated \"Recently Added\""

  def recently_added_rail(assigns) do
    assigns = assign(assigns, :heading, assigns.title || gettext("Recently Added"))

    ~H"""
    <div :if={@entries != []} id={@id} class="mb-6 md:mb-8">
      <div class="flex items-center gap-3 mb-3">
        <h2 class="text-2xl font-bold truncate">{@heading}</h2>
      </div>

      <.poster_rail id={"#{@id}-items"}>
        <div
          :for={{entry, index} <- Enum.with_index(@entries)}
          id={"#{@id}-item-#{entry.media_item.id}"}
          class={["snap-start flex-shrink-0", rail_card_class(:fluid)]}
        >
          <div class="card h-full bg-base-100 shadow-lg hover:shadow-xl transition-shadow duration-200 group">
            <.link navigate={~p"/media/#{entry.media_item.id}"}>
              <.poster_figure
                src={MediaImages.poster_url(entry.media_item, "w342")}
                alt={entry.media_item.title}
                class="rounded-t-box"
                loading={if(index < 6, do: nil, else: "lazy")}
              >
                <:overlay>
                  <span
                    :if={new_episode_label(entry)}
                    class="absolute bottom-1 left-1 right-1 badge badge-primary badge-sm justify-center truncate"
                  >
                    {new_episode_label(entry)}
                  </span>
                </:overlay>
              </.poster_figure>
            </.link>
            <.poster_card_body title={entry.media_item.title} />
          </div>
        </div>
      </.poster_rail>
    </div>
    """
  end

  # Only shows carry a count. A movie's arrival is the card itself, so a badge
  # would say nothing the poster does not already say.
  defp new_episode_label(%{media_item: %{type: "tv_show"}, new_episode_count: count})
       when is_integer(count) and count >= 1 do
    ngettext("%{count} new episode", "%{count} new episodes", count)
  end

  defp new_episode_label(_entry), do: nil

  @doc """
  One dashboard stat card, optionally a link.

  `navigate` is nil for a tile with no destination, which renders the plain
  card the dashboard had before. The caller decides whether a destination is
  allowed for the current viewer: the Storage tile's target is admin-only and
  this row renders for every role, so keeping the role test at the call site
  keeps authorization out of a presentation component.
  """
  attr :id, :string, required: true
  attr :icon, :string, required: true
  attr :label, :string, required: true
  attr :value, :any, required: true
  attr :caption, :string, required: true
  attr :navigate, :string, default: nil
  slot :detail, doc: "extra content under the caption, such as a progress bar"

  def stat_tile(assigns) do
    ~H"""
    <.link
      :if={@navigate}
      id={@id}
      navigate={@navigate}
      class="hover-3d grid w-full"
    >
      <div class="card bg-base-100 shadow-sm h-full">
        <.stat_tile_body icon={@icon} label={@label} value={@value} caption={@caption}>
          {render_slot(@detail)}
        </.stat_tile_body>
      </div>
      <.hover_3d_zones />
    </.link>
    <div :if={is_nil(@navigate)} id={@id} class="card bg-base-100 shadow-sm">
      <.stat_tile_body icon={@icon} label={@label} value={@value} caption={@caption}>
        {render_slot(@detail)}
      </.stat_tile_body>
    </div>
    """
  end

  @doc """
  The Storage tile's stacked bar and legend.

  With capacity known, segments are shares of the whole volume set, and space
  used by files outside the library shows as "Other files" so the bar adds up
  on a shared disk. Without it, segments are shares of what the library uses.
  """
  attr :breakdown, :map, required: true
  attr :capacity, :any, required: true, doc: "nil while measuring, then {:ok, map} or :unknown"

  def storage_bar(assigns) do
    assigns = assign(assigns, :segments, storage_segments(assigns.breakdown, assigns.capacity))

    ~H"""
    <div :if={@segments != []} id="storage-bar" class="mt-3">
      <div class="flex h-2 w-full rounded-full overflow-hidden bg-base-200">
        <div
          :for={seg <- @segments}
          id={"storage-bar-#{seg.key}"}
          class={["h-full", seg.class]}
          style={"width: #{seg.percent}%"}
          title={seg.label}
        >
        </div>
      </div>
      <ul class="flex flex-wrap gap-x-3 gap-y-1 mt-2 text-xs text-base-content/60">
        <li :for={seg <- @segments} class="flex items-center gap-1">
          <span class={["inline-block w-2 h-2 rounded-full", seg.class]}></span>{seg.label}
        </li>
      </ul>
    </div>
    """
  end

  @doc "A Movies/TV tile caption: this week's additions, or `fallback` with none."
  def added_caption(count, _fallback) when is_integer(count) and count > 0,
    do: ngettext("%{count} added this week", "%{count} added this week", count)

  def added_caption(_count, fallback), do: fallback

  @doc "The Downloads tile caption: count and speed, or that nothing is running."
  def downloads_caption(%{active: 0}), do: gettext("Nothing downloading")

  def downloads_caption(%{active: active, speed: nil}),
    do: ngettext("%{count} downloading", "%{count} downloading", active)

  def downloads_caption(%{active: active, speed: speed}) do
    ngettext("%{count} downloading", "%{count} downloading", active) <>
      " · " <> gettext("%{speed}/s", speed: MydiaWeb.DashboardLive.Text.format_bytes(speed))
  end

  @doc "The Storage tile caption: capacity and percentage when known."
  def storage_caption({:ok, %{total: total, free: free}}) when total > 0 do
    gettext("of %{size} (%{percent}%)",
      size: MydiaWeb.DashboardLive.Text.format_bytes(total),
      percent: round((total - free) / total * 100)
    )
  end

  def storage_caption(_capacity), do: gettext("Total storage used")

  defp storage_segments(breakdown, {:ok, %{total: total, free: free}}) when total > 0 do
    outside = max(total - free - breakdown.total, 0)

    (library_segments(breakdown, total) ++
       [
         segment(:outside, gettext("Other files"), "bg-base-content/30", outside, total),
         segment(:free, gettext("Free"), "bg-base-300", free, total)
       ])
    |> Enum.reject(&(&1.percent == 0))
  end

  defp storage_segments(%{total: 0}, _capacity), do: []

  defp storage_segments(breakdown, _capacity),
    do: breakdown |> library_segments(breakdown.total) |> Enum.reject(&(&1.percent == 0))

  defp library_segments(breakdown, whole) do
    [
      segment(:movies, gettext("Movies"), "bg-primary", breakdown.movies, whole),
      segment(:tv, gettext("TV"), "bg-secondary", breakdown.tv, whole),
      segment(:other, gettext("Other"), "bg-accent", breakdown.other, whole)
    ]
  end

  defp segment(key, label, class, bytes, whole) do
    %{key: key, label: label, class: class, percent: Float.round(bytes / whole * 100, 2)}
  end

  # The body is repeated across both branches of stat_tile/1 by way of this
  # component rather than inline, because HEEx cannot swap a tag name and the
  # link and non-link branches need different elements.
  attr :icon, :string, required: true
  attr :label, :string, required: true
  attr :value, :any, required: true
  attr :caption, :string, required: true
  slot :inner_block

  defp stat_tile_body(assigns) do
    ~H"""
    <div class="card-body">
      <h2 class="card-title">
        <.icon name={@icon} class="w-6 h-6 text-primary" /> {@label}
      </h2>
      <p class="text-3xl font-bold">{@value}</p>
      <p class="text-sm text-base-content/60">{@caption}</p>
      {render_slot(@inner_block)}
    </div>
    """
  end

  @doc """
  Renders a consistent quick action card shortcut.
  """
  attr :id, :string, default: nil
  attr :navigate, :string, required: true
  attr :icon, :string, required: true
  attr :title, :string, required: true
  attr :description, :string, required: true
  attr :color, :string, default: "primary"
  attr :badge, :any, default: nil
  attr :border_class, :string, default: nil

  attr :compact, :boolean,
    default: false,
    doc: "half-width Home layout: smaller icon, no description"

  def quick_action_card(assigns) do
    ~H"""
    <.link
      id={@id}
      navigate={@navigate}
      class="hover-3d grid w-full"
    >
      <div class={["card bg-base-100 shadow-sm h-full", @border_class]}>
        <div class={["card-body flex-row items-center", if(@compact, do: "gap-3 p-4", else: "gap-4")]}>
          <div class={[
            "rounded-full flex items-center justify-center shrink-0",
            if(@compact, do: "w-9 h-9", else: "w-12 h-12"),
            color_bg_class(@color)
          ]}>
            <.icon
              name={@icon}
              class={"#{if(@compact, do: "w-5 h-5", else: "w-6 h-6")} #{color_text_class(@color)}"}
            />
          </div>
          <div class="flex-1 min-w-0">
            <h3 class={["font-semibold", if(@compact, do: "leading-tight", else: "truncate")]}>
              {@title}
            </h3>
            <p :if={not @compact} class="text-sm text-base-content/60 truncate">{@description}</p>
          </div>
          <div :if={@badge} class="badge badge-warning shrink-0">{@badge}</div>
        </div>
      </div>
      <.hover_3d_zones />
    </.link>
    """
  end

  @doc """
  The eight empty hover zones daisyUI's `hover-3d` reads the pointer from.

  Clickable Home cards tilt like the posters do: `hover-3d` needs the card as
  its first child followed by these zones, the same structure
  `MydiaWeb.CoreComponents.poster_figure/1` renders. Tiles with no destination
  stay still, so the motion only promises a click that exists.
  """
  def hover_3d_zones(assigns) do
    ~H"""
    <div :for={_ <- 1..8}></div>
    """
  end

  defp color_bg_class("primary"), do: "bg-primary/10"
  defp color_bg_class("secondary"), do: "bg-secondary/10"
  defp color_bg_class("accent"), do: "bg-accent/10"
  defp color_bg_class("warning"), do: "bg-warning/10"
  defp color_bg_class(_), do: "bg-base-200"

  defp color_text_class("primary"), do: "text-primary"
  defp color_text_class("secondary"), do: "text-secondary"
  defp color_text_class("accent"), do: "text-accent"
  defp color_text_class("warning"), do: "text-warning"
  defp color_text_class(_), do: "text-base-content"
end
