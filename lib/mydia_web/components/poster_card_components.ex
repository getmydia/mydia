defmodule MydiaWeb.PosterCardComponents do
  @moduledoc """
  The body of a poster card: a title box of reserved height, and a metadata
  block pinned to the card's bottom edge.

  This exists for the same reason `poster_figure/1` does. The markup was
  hand-copied across seven files and drifted, and the drift is visible. A long
  title wraps to two lines while a short one takes one, so everything below the
  title sits at a different height on each card in a row.

  Three details are load-bearing.

  `min-h-[2lh]` reserves two of the element's own line-heights, so the title box
  stays correct if the type scale changes. `add_media_live` previously hardcoded
  `h-10`, which is two lines only while the title is `text-sm`. Where `lh` is
  unsupported the declaration is dropped and the card falls back to the
  unreserved behaviour it had before, never to a clipped title.

  `font-semibold` rather than daisyUI's `card-title`. `.card-title` is
  `display: flex` in layer `daisyui.l1.l2.l3`, while `.line-clamp-2` is
  `display: -webkit-box` declared directly in `utilities`. A rule declared
  directly in a layer beats that layer's nested sublayers, so clamping wins, but
  only by cascade accident. What `card-title` contributed here was
  `font-weight: 600` plus flex properties that never applied.

  `mt-auto` on the metadata wrapper replaces daisyUI's
  `.card-body p { flex-grow: 1 }`, which pinned Discover's action button to the
  bottom only because its year happened to be a `p`. The wrapper repeats
  card-body's own `gap-2` so the gap between metadata children is unchanged. Gap
  and margin are additive, not interchangeable: a caller that also had margin
  utilities on those children (an `mt-1` on an overview paragraph, an `mt-2` on
  `card-actions`) must keep them, or that spacing is silently deleted.

  The caller's `.card` has to stretch to its row for `mt-auto` to have anything
  to push against. Where the card is nested below the grid or flex item rather
  than being it, the caller adds `h-full`.
  """

  use Phoenix.Component
  use Gettext, backend: MydiaWeb.Gettext

  @doc """
  Renders a poster card's body.

  The `title` is rendered clamped to two lines and repeated in the `title`
  attribute, so a clamped title is still readable on hover.

  ## Example

      <.poster_card_body title={item.title}>
        <:meta>
          <span class="text-xs text-base-content/70">{item.year}</span>
        </:meta>
      </.poster_card_body>
  """
  attr :title, :string, required: true

  slot :meta,
    doc: "badges, year, counts and actions, pinned to the card's bottom edge"

  def poster_card_body(assigns) do
    ~H"""
    <div class="card-body p-3">
      <h3 class="font-semibold text-sm line-clamp-2 min-h-[2lh]" title={@title}>
        {@title}
      </h3>
      <div :if={@meta != []} class="mt-auto flex flex-col gap-2">
        {render_slot(@meta)}
      </div>
    </div>
    """
  end

  @doc """
  The horizontal scroller every poster rail sits in.

  `poster_figure/1` scales and tilts the poster past its card on hover. A
  horizontal scroller clips vertically too (a `visible` overflow axis computes
  to `auto` when the other axis is not `visible`), so a rail with no room of
  its own crops that pop-out. This one pads all four sides by 12px for it and
  pulls the padding back with negative margins: cards stay aligned with the
  heading, and the bottom keeps exactly the 8px the old `pb-2` reserved for
  the scrollbar. `scroll-px-3` keeps a snapped card clear of the side padding.

  It also mounts the `RailWheel` hook (`assets/js/hooks/rail_wheel.mjs`), so a
  plain vertical mouse wheel scrolls the rail sideways. The hook hands the
  wheel back to the page while a page scroll is passing over the rail and at
  either end, so scrolling down a page of rails never stalls on one. LiveView
  only mounts a hook on an element with an id, hence the required `id`.

  `data-scroll-rail` tells the mobile layout sweep
  (`test/mydia_web/features/mobile_layout_sweep_test.exs`) that this element
  scrolls sideways on purpose.

  ## Example

      <.poster_rail id="my-rail">
        <div :for={item <- @items} class="snap-start flex-shrink-0 w-36">...</div>
      </.poster_rail>
  """
  attr :id, :string, required: true
  attr :class, :any, default: nil
  attr :rest, :global

  slot :inner_block, required: true

  def poster_rail(assigns) do
    ~H"""
    <%!-- The @container wrapper is what a fluid card's width queries: the
          scroller itself sits inside its negative margins, so the wrapper is
          the one whose width is the content column's. --%>
    <div class="@container">
      <div
        id={@id}
        phx-hook="RailWheel"
        data-scroll-rail
        class={[
          "flex gap-3 overflow-x-auto snap-x scroll-smooth scroll-px-3 p-3 -mx-3 -mt-3 -mb-1",
          @class
        ]}
        {@rest}
      >
        {render_slot(@inner_block)}
      </div>
    </div>
    """
  end

  @doc """
  A rail card's width classes.

  `:fixed` is the 144px card every rail used to have. `:fluid` starts there and
  steps up with the rail's own width (a container query on `poster_rail/1`'s
  wrapper), reaching 240px when the rail is about a 2K screen wide, so a wide
  screen shows bigger posters instead of a third of a row of empty space.
  """
  @spec rail_card_class(:fixed | :fluid) :: String.t()
  def rail_card_class(:fixed), do: "w-36"
  def rail_card_class(:fluid), do: "w-36 @4xl:w-40 @6xl:w-44 @[100rem]:w-52 @[130rem]:w-60"

  @doc """
  Width classes for a landscape (backdrop) rail card, sized like
  `rail_card_class/1`: fixed, or growing with the rail's container.
  """
  def backdrop_card_class(:fixed), do: "w-72"
  def backdrop_card_class(:fluid), do: "w-72 @4xl:w-80 @[100rem]:w-96 @[130rem]:w-[26rem]"

  # A TMDB page. Both Metadata.trending_movies/0 and Metadata.discover/2 return
  # a provider page uncapped, so a skeleton grid of this size is replaced
  # one-for-one by real cards and the grid does not resize when they land.
  @skeleton_count 20

  @doc """
  Renders a grid of placeholder cards shaped like a `poster_card_body/1` card.

  Sits beside `poster_card_body/1` rather than in a generic module because the
  two have to keep the same shape, and co-location is the only thing that
  makes a drift visible in review.

  `columns` is a parameter because the consumers genuinely differ: Discover
  drives columns from `GridDensityComponents.grid_columns_class/1` across three
  density levels, while the Dashboard trending rows hardcode a 2/3/4/5 grid.
  Each caller passes the same string its real grid uses, so the placeholder and
  the results lay out identically.

  Reduced motion needs no handling here. daisyUI gates the shimmer behind
  `prefers-reduced-motion: no-preference` and leaves a flat base-300 fill
  otherwise.
  """
  attr :id, :string, default: nil
  attr :count, :integer, default: @skeleton_count
  attr :columns, :string, required: true
  attr :gap, :string, default: "gap-4 md:gap-5"

  def poster_card_grid_skeleton(assigns) do
    ~H"""
    <div
      id={@id}
      class={["grid", @gap, @columns]}
      role="status"
      aria-label={gettext("Loading titles")}
    >
      <%!-- 1..@count//1 rather than 1..@count: with an implicit step, Elixir
            infers -1 whenever @count < 1, so 1..0 is [1, 0] and count: 0 would
            render two stray cards instead of none. The explicit ascending
            step makes 0 and negative counts render zero cards. --%>
      <div :for={_ <- 1..@count//1} class="card bg-base-100 shadow-lg h-full">
        <div class="skeleton aspect-[2/3] rounded-t-box rounded-b-none"></div>
        <div class="card-body p-3">
          <div class="skeleton h-4 w-full"></div>
          <div class="skeleton h-4 w-2/3"></div>
          <%!-- gap-4, not poster_card_body's gap-2 above: every real action
                element (badges, add button) also carries its own mt-2 on top
                of card-body's gap, so real cards space these by 16px total. --%>
          <div class="mt-auto flex flex-col gap-4">
            <%!-- h-4, not h-3: text-xs line-height is 1rem/16px and is not
                  derived from its 0.75rem font-size, so h-4 matches the real
                  year bar's rendered height. --%>
            <div class="skeleton h-4 w-10"></div>
            <div class="skeleton h-8 w-full"></div>
          </div>
        </div>
      </div>
    </div>
    """
  end

  @doc """
  Renders a single horizontal rail of placeholder cards shaped like a `media_rail/1` card.
  """
  attr :id, :string, required: true
  attr :count, :integer, default: 10
  attr :size, :atom, default: :fixed, values: [:fixed, :fluid]
  attr :variant, :atom, default: :poster, values: [:poster, :backdrop]

  def poster_card_rail_skeleton(assigns) do
    ~H"""
    <.poster_rail id={@id} role="status" aria-label={gettext("Loading titles")}>
      <div
        :for={_ <- 1..@count//1}
        data-skeleton-card
        class={[
          "flex-shrink-0",
          if(@variant == :backdrop, do: backdrop_card_class(@size), else: rail_card_class(@size))
        ]}
      >
        <div class="card bg-base-100 shadow-lg h-full">
          <div class={[
            "skeleton rounded-t-box rounded-b-none",
            if(@variant == :backdrop, do: "aspect-video", else: "aspect-[2/3]")
          ]}>
          </div>
          <div class="card-body p-3">
            <div class="skeleton h-4 w-full"></div>
            <div class="skeleton h-4 w-2/3"></div>
            <div class="mt-auto flex flex-col gap-4">
              <div class="skeleton h-4 w-10"></div>
              <div class="skeleton h-8 w-full"></div>
            </div>
          </div>
        </div>
      </div>
    </.poster_rail>
    """
  end
end
