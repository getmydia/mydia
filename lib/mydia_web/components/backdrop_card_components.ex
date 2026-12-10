defmodule MydiaWeb.BackdropCardComponents do
  @moduledoc """
  A landscape media card: the title's backdrop at 16:9, its rating and
  library state, and the same Add / Request / Go to action as the poster
  card (`MydiaWeb.DiscoverComponents.trending_card/1`).

  Drawn by `media_rail/1` with `variant={:backdrop}`, which Home uses for its
  trending rails. A title without a backdrop shows its poster centred over a
  blurred copy of itself, so the row keeps one shape.
  """
  use Phoenix.Component
  use Gettext, backend: MydiaWeb.Gettext

  import MydiaWeb.CoreComponents, only: [icon: 1]

  alias Mydia.Metadata.ImageUrl
  alias MydiaWeb.DiscoverComponents

  attr :item, :map, required: true
  attr :media_type, :atom, required: true
  attr :current_user, :map, required: true
  attr :adding_ids, :any, default: MapSet.new()
  attr :requesting_item_id, :string, default: nil
  # :any, as on trending_card/1: a string event name or a JS struct.
  attr :on_select, :any, default: "show_details"
  attr :navigate, :string, default: nil
  attr :add_event, :string, default: "add_to_library"
  attr :request_event, :string, default: "request_media"
  attr :can_add, :boolean, default: true

  def backdrop_card(assigns) do
    assigns =
      assign(assigns, :adding?, DiscoverComponents.adding_item?(assigns.item, assigns.adding_ids))

    ~H"""
    <div
      data-backdrop-card
      class="card bg-base-100 shadow-lg hover:shadow-xl transition-shadow relative group h-full"
    >
      <span
        :if={rating(@item)}
        data-role="backdrop-rating"
        class="badge badge-warning badge-sm gap-1 shadow-md absolute top-2 left-2 z-10"
      >
        <.icon name="hero-star-solid" class="w-3 h-3" />{rating(@item)}
      </span>
      <div
        :if={@item.in_library}
        class={[
          "absolute top-2 right-2 z-10 w-6 h-6 rounded-full flex items-center justify-center shadow-md",
          if(@item.monitored, do: "bg-success", else: "bg-base-300")
        ]}
      >
        <.icon
          name={if(@item.monitored, do: "hero-check-mini", else: "hero-minus-small")}
          class={
            if(@item.monitored,
              do: "w-4 h-4 text-success-content",
              else: "w-4 h-4 text-base-content/60"
            )
          }
        />
      </div>
      <%= cond do %>
        <% @navigate -> %>
          <.link navigate={@navigate} class="block">
            <.backdrop_figure item={@item} class="cursor-pointer" />
          </.link>
        <% @on_select -> %>
          <div phx-click={@on_select} phx-value-id={@item.provider_id} phx-value-type={@media_type}>
            <.backdrop_figure item={@item} class="cursor-pointer" />
          </div>
        <% true -> %>
          <.backdrop_figure item={@item} />
      <% end %>
      <div class="card-body p-3 gap-1">
        <h3 class="font-semibold text-sm leading-snug line-clamp-1" title={@item.title}>
          {@item.title}
        </h3>
        <p :if={@item.year} class="text-xs text-base-content/60">{@item.year}</p>
        <DiscoverComponents.trending_card_action
          item={@item}
          media_type={@media_type}
          current_user={@current_user}
          adding={@adding?}
          requesting_item_id={@requesting_item_id}
          add_event={@add_event}
          request_event={@request_event}
          can_add={@can_add}
        />
      </div>
    </div>
    """
  end

  attr :item, :map, required: true
  attr :class, :string, default: nil

  defp backdrop_figure(assigns) do
    ~H"""
    <figure class={[
      "relative aspect-video overflow-hidden rounded-t-box bg-base-300",
      @class
    ]}>
      <%= cond do %>
        <% present?(@item.backdrop_path) -> %>
          <img
            src={ImageUrl.backdrop_url(@item.backdrop_path, "w780")}
            alt={@item.title}
            loading="lazy"
            class="h-full w-full object-cover transition-transform duration-300 group-hover:scale-105"
          />
        <% present?(Map.get(@item, :poster_path)) -> %>
          <img
            src={ImageUrl.poster_url(@item.poster_path, "w342")}
            alt=""
            aria-hidden="true"
            loading="lazy"
            class="absolute inset-0 h-full w-full object-cover blur-xl scale-110 opacity-60"
          />
          <img
            src={ImageUrl.poster_url(@item.poster_path, "w342")}
            alt={@item.title}
            loading="lazy"
            class="relative mx-auto h-full object-contain"
          />
        <% true -> %>
          <div class="flex h-full items-center justify-center text-base-content/30">
            <.icon name="hero-film" class="w-10 h-10" />
          </div>
      <% end %>
    </figure>
    """
  end

  defp present?(value), do: is_binary(value) and value != ""

  defp rating(item) do
    case Map.get(item, :vote_average) do
      vote when is_number(vote) and vote > 0 -> Float.round(vote / 1, 1)
      _ -> nil
    end
  end
end
