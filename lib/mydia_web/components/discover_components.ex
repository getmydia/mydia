defmodule MydiaWeb.DiscoverComponents do
  @moduledoc """
  Shared media card and rail components, used by Dashboard, Discover, and the
  media detail page's Collection and recommendations strips.
  """
  use Phoenix.Component
  use Gettext, backend: MydiaWeb.Gettext

  import MydiaWeb.CoreComponents, only: [icon: 1, poster_figure: 1]

  import MydiaWeb.PosterCardComponents,
    only: [backdrop_card_class: 1, poster_card_body: 1, poster_rail: 1, rail_card_class: 1]

  alias Mydia.Accounts.DiscoverIgnores
  alias Mydia.Metadata.ImageUrl
  alias Mydia.Metadata.Ref
  alias MydiaWeb.BackdropCardComponents
  alias MydiaWeb.LibraryComponents

  use Phoenix.VerifiedRoutes,
    endpoint: MydiaWeb.Endpoint,
    router: MydiaWeb.Router,
    statics: MydiaWeb.static_paths()

  @doc """
  Renders a trending media card with poster, status badge, title, year,
  and an action button (Add to Library / Request / Go to Movie/Show).

  ## Attributes

    * `item` - enriched search result map with `in_library`, `monitored`,
      `id`, `provider_id`, `poster_path`, `title`, `year` fields.
    * `media_type` - `:movie` or `:tv_show`.
    * `current_user` - current user struct (for guest vs admin logic).
    * `adding_ids` - MapSet of provider ids whose add is in flight.
  """
  attr :item, :map, required: true
  attr :media_type, :atom, required: true
  attr :current_user, :map, required: true
  # The ids whose add is in flight. A MapSet rather than a single id because
  # every rail can have several adds running at once, and a single id has to
  # pick an arbitrary survivor when one of them finishes (#459). Members are a
  # mix by host: DiscoverLive holds `Ref.t()` tuples (matched by full ref
  # equality, so a same-numbered TMDB and TVDB id cannot cross-clear each
  # other's spinner); the franchise and recommendation rails hold plain
  # tmdb ids, which are always TMDB and so compared as strings against
  # `item.provider_id`.
  attr :adding_ids, MapSet, default: MapSet.new()
  attr :requesting_item_id, :string, default: nil
  # :any rather than :string because nil is a meaningful value here: it renders
  # an inert poster, which is what a LiveView with no select handler needs.
  # Typing this :string makes `on_select={nil}` a compile error under
  # --warnings-as-errors.
  attr :on_select, :any, default: "show_details"
  attr :navigate, :string, default: nil
  # The action buttons are the card's event contract with its host LiveView.
  # Discover handles "add_to_library"/"request_media", so those stay the
  # defaults, but a host with different handlers must be able to say so:
  # emitting an event the host does not handle raises FunctionClauseError and
  # kills the LiveView process on the very first click.
  attr :add_event, :string, default: "add_to_library"
  attr :request_event, :string, default: "request_media"
  attr :can_add, :boolean, default: true
  # The card for the title whose page you are already on. It draws the ring and
  # renders no action, because a "Go to Movie" pointing at the current page is
  # nonsense.
  attr :current, :boolean, default: false
  # "lazy" is the safe default: eagerly fetching every card, including the
  # ones below the fold, is what starved the Dashboard's actual LCP poster
  # under 40 competing requests. A caller with a poster above the fold
  # (roughly the first grid row on Dashboard and Discover) opts out with
  # loading={nil}, which renders no loading attribute at all.
  attr :loading, :string, default: "lazy"
  # w500 is the right size for a grid card; a rail card is w-36 (144px), which
  # wants the smaller w342 step.
  attr :poster_size, :string, default: "w500"
  # Discover's ignore list (#1379). Only Discover passes these, so every other
  # host renders exactly as before. `ignore_event` draws the eye-slash button
  # on an unowned card; `ignored` dims the card and, with `unignore_event`,
  # swaps its action for Unignore.
  attr :ignore_event, :string, default: nil
  attr :unignore_event, :string, default: nil
  attr :ignored, :boolean, default: false
  # Set by media_rail to its own id, so a title shown in two rails (two
  # regional rows) still gets unique ignore/unignore ids. The grid leaves it
  # nil, where each title appears once.
  attr :dom_scope, :string, default: nil

  def trending_card(assigns) do
    assigns =
      assigns
      |> assign(:adding?, adding?(assigns))
      |> assign(:ref_param, ignore_ref_param(assigns))

    assigns = assign(assigns, :ignore_dom_id, ignore_dom_id(assigns))

    ~H"""
    <div class={[
      "card bg-base-100 shadow-lg hover:shadow-xl transition-shadow relative group h-full",
      @current && "ring-2 ring-primary",
      @ignored && "[&_figure]:opacity-50 [&_figure]:grayscale"
    ]}>
      <%= if @ignored do %>
        <div class="absolute top-2 left-2 z-10">
          <span class="badge badge-neutral badge-sm gap-1 shadow-md">
            <.icon name="hero-eye-slash-mini" class="w-3 h-3" />
            {pgettext("discover title state", "Ignored")}
          </span>
        </div>
      <% end %>
      <button
        :if={@ignore_event && not @item.in_library && not @ignored && not @current}
        id={"discover-ignore-#{@ignore_dom_id}"}
        type="button"
        phx-click={@ignore_event}
        phx-value-ref={@ref_param}
        phx-value-media_type={@media_type}
        aria-label={gettext("Ignore")}
        title={gettext("Ignore")}
        class="btn btn-circle btn-sm absolute top-2 right-2 z-10 bg-base-100/85 border-0 shadow-md transition-opacity [@media(hover:hover)]:opacity-0 group-hover:opacity-100 focus-visible:opacity-100"
      >
        <.icon name="hero-eye-slash" class="w-4 h-4" />
      </button>
      <%= if (vote = Map.get(@item, :vote_average)) && vote > 0 && not @ignored do %>
        <div class="absolute top-2 left-2 z-10">
          <div class="badge badge-warning gap-1 shadow-md">
            <.icon name="hero-star-solid" class="w-3 h-3" />
            <span class="text-xs">{Float.round(vote / 1, 1)}</span>
          </div>
        </div>
      <% end %>
      <%= if @item.in_library do %>
        <div class="absolute top-2 right-2 z-10">
          <%= if @item.monitored do %>
            <div class="w-6 h-6 rounded-full bg-success flex items-center justify-center shadow-md">
              <.icon name="hero-check-mini" class="w-4 h-4 text-success-content" />
            </div>
          <% else %>
            <div class="w-6 h-6 rounded-full bg-base-300 flex items-center justify-center shadow-md">
              <.icon name="hero-minus-small" class="w-4 h-4 text-base-content/60" />
            </div>
          <% end %>
        </div>
      <% end %>
      <%= cond do %>
        <%!-- The card for the title whose page you are already on. It draws the
              ring, renders no action, and must not open a dialog about itself:
              the franchise strip gives it no `navigate` on purpose, so without
              this branch a rail-level on_select would make it clickable. --%>
        <% @current -> %>
          <.card_poster
            item={@item}
            media_type={@media_type}
            loading={@loading}
            poster_size={@poster_size}
            class="rounded-t-box"
          />
        <% @navigate -> %>
          <.link navigate={@navigate} class="block">
            <.card_poster
              item={@item}
              media_type={@media_type}
              loading={@loading}
              poster_size={@poster_size}
              class="cursor-pointer rounded-t-box"
            />
          </.link>
        <% @on_select -> %>
          <div
            phx-click={@on_select}
            phx-value-id={@item.provider_id}
            phx-value-type={@media_type}
          >
            <.card_poster
              item={@item}
              media_type={@media_type}
              loading={@loading}
              poster_size={@poster_size}
              class="cursor-pointer rounded-t-box"
            />
          </div>
        <% true -> %>
          <.card_poster
            item={@item}
            media_type={@media_type}
            loading={@loading}
            poster_size={@poster_size}
            class="rounded-t-box"
          />
      <% end %>
      <.poster_card_body title={@item.title}>
        <:meta>
          <p :if={@item.year} class="text-xs text-base-content/60">{@item.year}</p>
          <button
            :if={@ignored && @unignore_event}
            id={"discover-unignore-#{@ignore_dom_id}"}
            type="button"
            phx-click={@unignore_event}
            phx-value-ref={@ref_param}
            phx-value-media_type={@media_type}
            class="btn btn-sm mt-2 w-full"
          >
            <.icon name="hero-eye" class="w-4 h-4" /> {gettext("Unignore")}
          </button>
          <.trending_card_action
            :if={not @current and not (@ignored and @unignore_event != nil)}
            item={@item}
            media_type={@media_type}
            current_user={@current_user}
            adding={@adding?}
            requesting_item_id={@requesting_item_id}
            add_event={@add_event}
            request_event={@request_event}
            can_add={@can_add}
          />
        </:meta>
      </.poster_card_body>
    </div>
    """
  end

  # "tmdb:123" -> "tmdb-123": a colon in an id needs escaping in every CSS
  # selector a test or hook writes against it.
  @doc false
  def dom_ref(ref_param), do: String.replace(ref_param, ":", "-")

  # The grid holds one media type per page, so its ids stay
  # "tmdb-123". A rail can mix a movie and a show with the same provider id, so
  # rail ids carry the rail and the media type: "<rail id>-tv_show-tmdb-123".
  defp ignore_dom_id(%{ref_param: nil}), do: nil
  defp ignore_dom_id(%{dom_scope: nil, ref_param: ref}), do: dom_ref(ref)

  defp ignore_dom_id(%{dom_scope: scope, media_type: type, ref_param: ref}),
    do: "#{scope}-#{type}-#{dom_ref(ref)}"

  # Only built when Discover asked for ignore controls: other hosts (the
  # franchise strip's current-title card) pass plain maps, which
  # Ref.from_search_result/1 rejects on purpose.
  defp ignore_ref_param(%{ignore_event: nil, ignored: false}), do: nil
  defp ignore_ref_param(%{item: item}), do: Ref.to_param(Ref.from_search_result(item))

  # Members and provider ids are normalised to strings on both sides, except a
  # ref-tuple member (DiscoverLive), which is compared by full ref equality
  # instead. The hosts genuinely disagree about the shape and cannot cheaply be
  # made to agree, and a mismatch under MapSet.member?/2 would silently draw no
  # spinner at all.
  defp adding?(%{item: item, adding_ids: adding_ids}), do: adding_item?(item, adding_ids)

  @doc false
  def adding_item?(item, adding_ids) do
    provider_id = to_string(item.provider_id)

    Enum.any?(adding_ids, fn
      {_provider, _id} = ref -> ref == Ref.from_search_result(item)
      other -> to_string(other) == provider_id
    end)
  end

  @doc """
  Renders a horizontal strip of media cards under a heading.

  Reuses `trending_card/1` so an owned title carries the same badge and an
  unowned one the same add-or-request action as it would on the Discover grid.
  The strip renders nothing at all when `items` is empty, which is the designed
  behaviour for a title TMDB has no recommendations for and for a movie in no
  collection.

  An item may carry these optional keys:

    * `:navigate` - the poster becomes a link instead of a click target, which
      is how an owned title reaches its own page from a LiveView that has no
      `show_details` handler.
    * `:current` - the card draws the primary ring and renders no action,
      because this is the title whose page the user is already on.
  """
  attr :items, :list, required: true
  attr :media_type, :atom, required: true
  attr :current_user, :map, required: true
  attr :adding_ids, MapSet, default: MapSet.new()
  attr :requesting_item_id, :string, default: nil

  attr :id, :string, default: "media-rail"
  # nil falls back to a translated "More like this" at render time: an attr
  # default is evaluated at compile time, before any locale is set.
  attr :title, :string, default: nil
  attr :show_header, :boolean, default: true
  # :any, not :string - see the note on trending_card/1. nil renders an inert
  # poster, which is what a host with no show_details handler needs.
  attr :on_select, :any, default: "show_details"
  # Forwarded to trending_card/1. A host LiveView that does not handle
  # "add_to_library"/"request_media" must override these or the first click on
  # an unowned card crashes it.
  attr :add_event, :string, default: "add_to_library"
  attr :request_event, :string, default: "request_media"
  attr :can_add, :boolean, default: true

  # Opt-in disclosure, off by default so Discover, Dashboard and the franchise
  # strip keep rendering exactly as before. A function component cannot hold
  # state, so the host LiveView owns `expanded` and handles `toggle_event`.
  attr :collapsible, :boolean, default: false
  attr :expanded, :boolean, default: true
  attr :toggle_event, :string, default: nil
  # Discover's ignore controls, passed through to each card (see
  # trending_card/1). `ignored_keys` is a set from DiscoverIgnores.keys/1; a
  # plain MapSet rather than a predicate so LiveView can change-track it.
  attr :ignore_event, :string, default: nil
  attr :unignore_event, :string, default: nil
  attr :ignored_keys, MapSet, default: MapSet.new()

  # :fluid cards grow with the rail on wide screens (Home); :fixed keeps the
  # 144px card everywhere else. See PosterCardComponents.rail_card_class/1.
  attr :size, :atom, default: :fixed, values: [:fixed, :fluid]

  # :backdrop draws landscape cards (BackdropCardComponents.backdrop_card/1)
  # instead of posters; only Home's trending rails use it.
  attr :variant, :atom, default: :poster, values: [:poster, :backdrop]

  slot :badge

  def media_rail(assigns) do
    if assigns.collapsible and is_nil(assigns.toggle_event) do
      raise ArgumentError,
            "media_rail #{inspect(assigns.id)} is collapsible but was given no " <>
              "toggle_event, so its header would render a chevron nothing can open"
    end

    assigns =
      assigns
      |> assign(:open?, not assigns.collapsible or assigns.expanded)
      |> assign(:heading, assigns.title || gettext("More like this"))

    ~H"""
    <div :if={@items != []} id={@id} class="mb-6 md:mb-8">
      <div :if={@show_header} class="flex items-center justify-between gap-3 mb-3">
        <%!-- The heading is repeated across both branches on purpose: HEEx cannot
              swap a tag name. The collapsible branch puts the button inside the
              heading rather than the other way around, because `button` takes
              phrasing content and a heading is not phrasing content. --%>
        <h2 :if={@collapsible} class="min-w-0">
          <button
            type="button"
            id={"#{@id}-toggle"}
            class="flex items-center gap-2 min-w-0 w-full cursor-pointer text-left"
            phx-click={@toggle_event}
            aria-expanded={to_string(@open?)}
            aria-controls={if @open?, do: "#{@id}-items"}
          >
            <.icon
              name={if @open?, do: "hero-chevron-down", else: "hero-chevron-right"}
              class="w-4 h-4 text-base-content/40 shrink-0"
            />
            <span class="text-lg md:text-xl font-semibold truncate">{@heading}</span>
            <span class="badge badge-ghost badge-sm shrink-0">{length(@items)}</span>
          </button>
        </h2>
        <h2 :if={not @collapsible} class="text-lg md:text-xl font-semibold truncate">{@heading}</h2>
        <div :if={@badge != []} class="flex-shrink-0">{render_slot(@badge)}</div>
      </div>

      <.poster_rail :if={@open?} id={"#{@id}-items"}>
        <div
          :for={item <- @items}
          id={rail_item_id(@id, item, @media_type)}
          class={[
            "snap-start flex-shrink-0",
            if(@variant == :backdrop, do: backdrop_card_class(@size), else: rail_card_class(@size))
          ]}
        >
          <BackdropCardComponents.backdrop_card
            :if={@variant == :backdrop}
            item={item}
            media_type={Map.get(item, :media_type) || @media_type}
            current_user={@current_user}
            adding_ids={@adding_ids}
            requesting_item_id={@requesting_item_id}
            on_select={@on_select}
            navigate={Map.get(item, :navigate)}
            add_event={@add_event}
            request_event={@request_event}
            can_add={@can_add}
          />
          <.trending_card
            :if={@variant == :poster}
            item={item}
            media_type={Map.get(item, :media_type) || @media_type}
            current_user={@current_user}
            adding_ids={@adding_ids}
            current={Map.get(item, :current, false)}
            requesting_item_id={@requesting_item_id}
            on_select={@on_select}
            navigate={Map.get(item, :navigate)}
            add_event={@add_event}
            request_event={@request_event}
            can_add={@can_add}
            poster_size="w342"
            ignore_event={@ignore_event}
            unignore_event={@unignore_event}
            ignored={DiscoverIgnores.ignored?(@ignored_keys, @media_type, item)}
            dom_scope={@id}
          />
        </div>
      </.poster_rail>
    </div>
    """
  end

  attr :item, :map, required: true
  attr :media_type, :atom, required: true
  attr :current_user, :map, required: true
  attr :adding, :boolean, default: false
  attr :requesting_item_id, :string, default: nil
  attr :add_event, :string, default: "add_to_library"
  attr :request_event, :string, default: "request_media"
  attr :can_add, :boolean, default: true

  attr :id_prefix, :string,
    default: nil,
    doc: "when set, the action gets the id `<prefix>-request|add|open-<provider_id>`"

  attr :class, :string, default: "mt-2 w-full", doc: "sizing classes for the action"

  @doc false
  def trending_card_action(assigns) do
    assigns = assign(assigns, :ref_param, Ref.to_param(Ref.from_search_result(assigns.item)))

    ~H"""
    <%= cond do %>
      <% not @item.in_library and guest?(@current_user) -> %>
        <button
          id={action_id(@id_prefix, "request", @item)}
          phx-click={@request_event}
          phx-value-ref={@ref_param}
          phx-value-media_type={@media_type}
          disabled={requested?(@item) or requesting?(@item, @requesting_item_id)}
          class={["btn btn-primary btn-sm", @class]}
        >
          <%= cond do %>
            <% requesting?(@item, @requesting_item_id) -> %>
              <span class="loading loading-spinner loading-xs"></span> {gettext("Requesting...")}
            <% requested?(@item) -> %>
              <.icon name="hero-check" class="w-4 h-4" /> {gettext("Requested")}
            <% true -> %>
              <.icon name="hero-paper-airplane" class="w-4 h-4" /> {pgettext(
                "media request",
                "Request"
              )}
          <% end %>
        </button>
      <% not @item.in_library and @can_add -> %>
        <div class={["join", @class]}>
          <%!-- The visible label is "Add", not "Add to Library". daisyUI's
                .btn has a fixed height (32px at btn-sm) and flex-wrap: nowrap,
                which stops the icon and label splitting but not the label's own
                text node from wrapping. "Add to Library" needs ~124px of button
                width; a w-36 rail card gives the add half of the join 91px, so
                it wrapped to two lines and spilled out of the pill. The full
                wording stays as the accessible name and the tooltip. --%>
          <button
            id={action_id(@id_prefix, "add", @item)}
            phx-click={@add_event}
            phx-value-ref={@ref_param}
            phx-value-media_type={@media_type}
            disabled={@adding}
            title={gettext("Add to Library")}
            aria-label={gettext("Add to Library")}
            class="btn btn-primary btn-sm join-item flex-1"
          >
            <%= if @adding do %>
              <span class="loading loading-spinner loading-xs"></span> {gettext("Adding...")}
            <% else %>
              <.icon name="hero-plus" class="w-4 h-4" /> {pgettext("add to library", "Add")}
            <% end %>
          </button>
          <LibraryComponents.library_picker_button
            ref={@ref_param}
            media_type={@media_type}
            title={@item.title}
          />
        </div>
      <% @item.in_library -> %>
        <.link
          id={action_id(@id_prefix, "open", @item)}
          navigate={library_path(@media_type, @item.id)}
          class={["btn btn-ghost btn-sm", @class]}
        >
          <.icon name="hero-arrow-right" class="w-4 h-4" />
          {if(@media_type == :movie, do: gettext("Go to Movie"), else: gettext("Go to Show"))}
        </.link>
      <% true -> %>
        <%!-- Unowned, and this viewer may neither add nor request. Rendering the
             owned branch here would build a link from a nil id. --%>
    <% end %>
    """
  end

  defp action_id(nil, _kind, _item), do: nil
  defp action_id(prefix, kind, item), do: "#{prefix}-#{kind}-#{item.provider_id}"

  # A guest requests rather than adds, so the guest branch is gated on the
  # request permission, not on `can_add`.
  # TMDB numbers movies and shows independently, so a rail that mixes them
  # (the Home "In your country" rail) can hold a movie and a show with the
  # same provider_id. The type suffix keeps their DOM ids apart; a card whose
  # type matches the rail keeps the plain id existing selectors rely on.
  defp rail_item_id(rail_id, item, rail_media_type) do
    case Map.get(item, :media_type) do
      type when type in [nil, rail_media_type] -> "#{rail_id}-item-#{item.provider_id}"
      type -> "#{rail_id}-item-#{item.provider_id}-#{type}"
    end
  end

  defp guest?(%{role: "guest"}), do: true
  defp guest?(_), do: false

  defp requested?(item), do: Map.get(item, :request_status) != nil

  defp requesting?(item, requesting_item_id),
    do: requesting_item_id != nil and requesting_item_id == to_string(item.provider_id)

  defp library_path(:movie, id), do: "/movies/#{id}"
  defp library_path(:tv_show, id), do: "/tv/#{id}"

  @doc """
  The infinite-scroll sentinel under a Discover grid.

  It asks for the next page about a screen and a half before the end. The host
  replies to `event` before the page is fetched and sets `loading_more`, so
  `data-has-more` is false while one is in flight; flipping back to true when
  it lands is what makes the hook ask again. A failed page keeps it false until
  Retry, which emits the same `event`.
  """
  attr :id, :string, required: true
  attr :has_more, :boolean, required: true
  attr :loading_more, :boolean, required: true
  attr :error?, :boolean, required: true
  attr :event, :string, default: "load_more"

  def load_more_sentinel(assigns) do
    ~H"""
    <div
      id={@id}
      phx-hook="LoadMoreSentinel"
      data-event={@event}
      data-has-more={to_string(@has_more and not @loading_more and not @error?)}
      class="flex justify-center py-8"
    >
      <%= cond do %>
        <% @error? -> %>
          <div id={"#{@id}-error"} class="flex items-center gap-3 text-sm text-base-content/60">
            {gettext("Couldn't load more results.")}
            <button
              id={"#{@id}-retry"}
              type="button"
              class="btn btn-ghost btn-sm"
              phx-click={@event}
            >
              <.icon name="hero-arrow-path" class="w-4 h-4" /> {gettext("Retry")}
            </button>
          </div>
        <% @has_more -> %>
          <span class="loading loading-spinner loading-md text-primary"></span>
        <% true -> %>
      <% end %>
    </div>
    """
  end

  @doc """
  Renders Discover's People grid (popular people or search results): round headshots with the name
  and a known-for line, each a button emitting `event` with the person's
  `id`, `name` and `profile_path`, the params the person popup opens with.
  The error state's Try again emits `retry_people_search`, which the host must
  handle.
  """
  attr :people, :list, required: true, doc: "`Mydia.Metadata.Structs.PersonSearchResult`s"
  attr :loading, :boolean, default: false
  attr :error, :any, default: nil
  attr :event, :string, required: true

  def people_results(assigns) do
    ~H"""
    <%= cond do %>
      <% @loading -> %>
        <div id="discover-people-loading" class="flex justify-center py-16">
          <span class="loading loading-spinner loading-lg text-primary"></span>
        </div>
      <% @error != nil -> %>
        <div
          id="discover-people-error"
          role="alert"
          class="alert alert-error alert-soft max-w-xl mx-auto"
        >
          <.icon name="hero-exclamation-triangle" class="w-5 h-5" />
          <span>{gettext("Could not load people. The metadata service may be unavailable.")}</span>
          <button
            id="discover-people-retry"
            type="button"
            phx-click="retry_people_search"
            class="btn btn-sm"
          >
            {gettext("Try again")}
          </button>
        </div>
      <% @people == [] -> %>
        <div
          id="discover-people-empty"
          class="flex flex-col items-center justify-center py-16 gap-4"
        >
          <div class="bg-base-200 rounded-full p-6">
            <.icon name="hero-user" class="w-10 h-10 text-base-content/40" />
          </div>
          <p class="text-lg font-medium text-base-content/80">{gettext("No people found")}</p>
        </div>
      <% true -> %>
        <div
          id="discover-people-results"
          class="grid grid-cols-3 sm:grid-cols-4 md:grid-cols-6 lg:grid-cols-8 gap-x-4 gap-y-6"
        >
          <button
            :for={person <- @people}
            id={"discover-person-#{person.tmdb_id}"}
            type="button"
            phx-click={@event}
            phx-value-id={person.tmdb_id}
            phx-value-name={person.name}
            phx-value-profile_path={person.profile_path}
            class="group self-start text-center cursor-pointer min-w-0"
          >
            <%= if person.profile_path do %>
              <img
                src={ImageUrl.profile_url(person.profile_path)}
                alt={person.name}
                loading="lazy"
                class="w-20 h-20 md:w-24 md:h-24 rounded-full object-cover mx-auto mb-2 transition group-hover:ring-2 group-hover:ring-primary"
              />
            <% else %>
              <div class="w-20 h-20 md:w-24 md:h-24 rounded-full bg-base-300 flex items-center justify-center mx-auto mb-2 transition group-hover:ring-2 group-hover:ring-primary">
                <.icon name="hero-user" class="w-10 h-10 text-base-content/30" />
              </div>
            <% end %>
            <p class="text-sm font-medium line-clamp-1">{person.name}</p>
            <p :if={known_for_line(person)} class="text-xs text-base-content/60 line-clamp-2">
              {known_for_line(person)}
            </p>
          </button>
        </div>
    <% end %>
    """
  end

  # TMDB's known-for titles, or the person's department when it lists none.
  defp known_for_line(%{known_for: [_ | _] = titles}), do: Enum.join(titles, ", ")
  defp known_for_line(%{known_for_department: department}), do: department

  attr :item, :map, required: true
  attr :media_type, :atom, required: true
  # nil renders no loading attribute at all. See the note on trending_card/1's
  # :loading attr for why that matters for an above-the-fold grid.
  attr :loading, :string, default: nil
  attr :poster_size, :string, default: "w500"
  attr :class, :string, default: nil

  defp card_poster(assigns) do
    ~H"""
    <.poster_figure
      src={@item.poster_path && ImageUrl.poster_url(@item.poster_path, @poster_size)}
      alt={@item.title}
      loading={@loading}
      fallback_icon={if(@media_type == :movie, do: "hero-film", else: "hero-tv")}
      class={@class}
    />
    """
  end
end
