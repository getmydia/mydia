defmodule MydiaWeb.DashboardLive.HeroComponents do
  @moduledoc """
  The trending hero at the top of Home: a movie carousel and a TV carousel
  side by side on large screens, stacked below that.

  Server-side only the first slide of each carousel is visible, so the page
  still shows one complete slide without JavaScript. The `HeroCarousel` hook
  takes over rotation from there.
  """
  use MydiaWeb, :html

  import MydiaWeb.DiscoverComponents, only: [trending_card_action: 1]

  alias MydiaWeb.DiscoverComponents

  alias Mydia.Metadata.ImageUrl
  alias MydiaWeb.DashboardLive.Hero

  attr :movies, :list, required: true
  attr :tv, :list, required: true
  attr :movies_loading, :boolean, default: false
  attr :tv_loading, :boolean, default: false
  attr :current_user, :map, default: nil
  attr :adding_ids, :any, default: MapSet.new()
  attr :requesting_item_id, :string, default: nil

  attr :genre_names, :map,
    default: %{movie: %{}, tv_show: %{}},
    doc: "`%{movie: %{id => name}, tv_show: %{id => name}}`"

  def hero_widget(assigns) do
    movie_slides = if assigns.movies_loading, do: [], else: Hero.slides(assigns.movies)
    tv_slides = if assigns.tv_loading, do: [], else: Hero.slides(assigns.tv)
    movie_side? = assigns.movies_loading or movie_slides != []
    tv_side? = assigns.tv_loading or tv_slides != []

    assigns =
      assigns
      |> assign(:movie_slides, movie_slides)
      |> assign(:tv_slides, tv_slides)
      |> assign(:movie_side?, movie_side?)
      |> assign(:tv_side?, tv_side?)
      |> assign(:single?, not (movie_side? and tv_side?))

    ~H"""
    <div
      :if={@movie_side? or @tv_side?}
      id="hero-widget"
      class="grid grid-cols-1 lg:grid-cols-2 gap-3 md:gap-4 mb-6 md:mb-8"
    >
      <.hero_side
        :if={@movie_side?}
        side="movie"
        media_type={:movie}
        label={gettext("Trending movies")}
        loading={@movies_loading}
        slides={@movie_slides}
        full={@single?}
        genre_names={@genre_names[:movie] || %{}}
        current_user={@current_user}
        adding_ids={@adding_ids}
        requesting_item_id={@requesting_item_id}
      />
      <.hero_side
        :if={@tv_side?}
        side="tv"
        media_type={:tv_show}
        label={gettext("Trending TV shows")}
        loading={@tv_loading}
        slides={@tv_slides}
        full={@single?}
        genre_names={@genre_names[:tv_show] || %{}}
        current_user={@current_user}
        adding_ids={@adding_ids}
        requesting_item_id={@requesting_item_id}
      />
    </div>
    """
  end

  attr :side, :string, required: true
  attr :media_type, :atom, required: true
  attr :label, :string, required: true
  attr :loading, :boolean, required: true
  attr :slides, :list, required: true
  attr :full, :boolean, required: true
  attr :genre_names, :map, required: true
  attr :current_user, :map, default: nil
  attr :adding_ids, :any, required: true
  attr :requesting_item_id, :string, default: nil

  defp hero_side(%{loading: true} = assigns) do
    ~H"""
    <div
      id={"hero-#{@side}-skeleton"}
      class={["skeleton rounded-box", aspect_class(@full), @full && "lg:col-span-2"]}
    >
    </div>
    """
  end

  defp hero_side(assigns) do
    ~H"""
    <section
      id={"hero-#{@side}"}
      phx-hook="HeroCarousel"
      data-active="0"
      data-unmute-label={gettext("Unmute trailer")}
      aria-roledescription="carousel"
      aria-live="off"
      aria-label={@label}
      class={[
        "relative overflow-hidden rounded-box bg-base-300",
        aspect_class(@full),
        @full && "lg:col-span-2"
      ]}
    >
      <article
        :for={{item, index} <- Enum.with_index(@slides)}
        id={"hero-#{@side}-slide-#{item.provider_id}"}
        data-index={index}
        data-hero-slide
        data-id={item.provider_id}
        data-type={@media_type}
        aria-roledescription="slide"
        aria-label={item.title}
        class={["absolute inset-0", index > 0 && "hidden"]}
      >
        <img
          src={ImageUrl.backdrop_url(item.backdrop_path, "w1280")}
          alt=""
          loading={if(index == 0, do: "eager", else: "lazy")}
          class="absolute inset-0 h-full w-full object-cover"
        />
        <%!-- The hook puts the hover trailer here; ignored by patches so a
              re-render does not tear down a playing trailer. --%>
        <div
          id={"hero-#{@side}-trailer-#{item.provider_id}"}
          data-hero-trailer
          phx-update="ignore"
          class="absolute inset-0 overflow-hidden"
        >
        </div>
        <div class="absolute inset-0 bg-gradient-to-t from-base-300 via-base-300/60 to-transparent">
        </div>
        <span
          :if={rating(item)}
          data-role="hero-rating"
          class="badge badge-warning badge-sm absolute top-3 right-3 gap-1 font-semibold"
        >
          <.icon name="hero-star-solid" class="w-3 h-3" />{rating(item)}
        </span>
        <div class="absolute inset-x-0 bottom-0 p-4 md:p-6 flex flex-col gap-1.5">
          <span class="badge badge-primary badge-sm font-semibold uppercase tracking-wider">
            {@label}
          </span>
          <h3 class="text-2xl xl:text-3xl font-bold leading-tight line-clamp-2">{item.title}</h3>
          <p
            :if={meta(item, @genre_names) != []}
            data-role="hero-meta"
            class="text-sm text-base-content/70"
          >
            {Enum.join(meta(item, @genre_names), " · ")}
          </p>
          <div class="flex flex-wrap items-center gap-2 mt-2">
            <.trending_card_action
              item={item}
              media_type={@media_type}
              current_user={@current_user}
              adding={DiscoverComponents.adding_item?(item, @adding_ids)}
              requesting_item_id={@requesting_item_id}
              id_prefix={"hero-#{@side}"}
              class="w-auto min-w-32"
            />
            <button
              id={"hero-#{@side}-details-#{item.provider_id}"}
              type="button"
              phx-click="show_details"
              phx-value-id={item.provider_id}
              phx-value-type={@media_type}
              class="btn btn-sm btn-ghost bg-base-100/30 backdrop-blur"
            >
              <.icon name="hero-information-circle" class="w-4 h-4" /> {gettext("Details")}
            </button>
          </div>
        </div>
      </article>
      <%!-- On a phone the actions fill the bottom row, so the controls sit
            top-left there and move beside the actions from sm up. --%>
      <div
        :if={length(@slides) > 1}
        data-hero-controls
        class="absolute top-3 left-3 sm:top-auto sm:left-auto sm:bottom-4 sm:right-4 md:bottom-6 md:right-6 flex items-center gap-1.5"
      >
        <%!-- A toggle: the label stays, the hook flips aria-pressed and the
              icon. --%>
        <button
          id={"hero-#{@side}-pause"}
          type="button"
          data-hero-pause
          aria-label={gettext("Pause rotation")}
          aria-pressed="false"
          class="btn btn-xs btn-circle btn-ghost bg-base-100/30 backdrop-blur mr-1"
        >
          <.icon name="hero-pause-solid" class="w-3 h-3" data-icon="pause" />
          <.icon name="hero-play-solid" class="w-3 h-3 hidden" data-icon="play" />
        </button>
        <button
          :for={index <- 0..(length(@slides) - 1)}
          id={"hero-#{@side}-dot-#{index}"}
          type="button"
          data-hero-dot={index}
          aria-label={gettext("Show slide %{number}", number: index + 1)}
          aria-current={if(index == 0, do: "true", else: "false")}
          class={[
            "h-2 rounded-full transition-all duration-300",
            if(index == 0, do: "w-6 bg-primary", else: "w-2 bg-base-content/40")
          ]}
        ></button>
      </div>
    </section>
    """
  end

  # 21:9 suits a carousel that spans the page, or half of a very wide one.
  # Half of a laptop-width page at 21:9 is too short for the title and
  # actions, so it stays 16:9 there.
  defp aspect_class(true), do: "aspect-video lg:aspect-[21/9]"
  defp aspect_class(false), do: "aspect-video min-[1920px]:aspect-[21/9]"

  defp rating(%{vote_average: value}) when is_number(value) and value > 0,
    do: :erlang.float_to_binary(value * 1.0, decimals: 1)

  defp rating(_), do: nil

  defp meta(item, genre_names) do
    year = Map.get(item, :year)
    Enum.reject([year && to_string(year)], &is_nil/1) ++ Hero.genres_for(item, genre_names)
  end
end
