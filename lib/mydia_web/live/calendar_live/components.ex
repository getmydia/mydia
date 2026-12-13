defmodule MydiaWeb.CalendarLive.Components do
  @moduledoc """
  The calendar page's header pieces (view switcher, period navigation,
  filters, legend) and the item building blocks shared by the agenda and the
  week and month grids.

  Every link here is a `patch` or a `navigate`; the paths are built by
  `MydiaWeb.CalendarLive.Index` and passed in, so this module never needs to
  know which URL params are defaults.
  """

  use MydiaWeb, :html

  alias Mydia.Media.Structs.CalendarEntry
  alias Mydia.Metadata.ImageUrl
  alias MydiaWeb.CalendarStatus

  ## Header

  attr :view, :atom, required: true
  attr :paths, :map, required: true, doc: "view => patch path"

  @doc """
  Agenda / Week / Month as a `join` of patch links.

  `MydiaWeb.SegmentedControl` only emits `phx-click` buttons, and these need
  to be links so the view lives in the URL. The styling follows that
  component's rules: the current view is `btn-primary`, the others are plain
  `.btn` with a hairline border, never `btn-ghost`.
  """
  def view_switcher(assigns) do
    assigns =
      assign(assigns, :options, [
        {:agenda, gettext("Agenda"), "hero-list-bullet"},
        {:week, gettext("Week"), "hero-view-columns"},
        {:month, gettext("Month"), "hero-calendar-days"}
      ])

    ~H"""
    <div id="calendar-view-switcher" class="join" role="group" aria-label={gettext("Calendar view")}>
      <.link
        :for={{value, label, icon} <- @options}
        id={"calendar-view-#{value}"}
        patch={Map.fetch!(@paths, value)}
        aria-current={@view == value && "page"}
        aria-label={label}
        class={[
          "btn btn-sm join-item gap-1.5",
          @view == value && "btn-primary",
          @view != value && "border-base-content/20 dark:hover:bg-base-300"
        ]}
      >
        <.icon name={icon} class="size-4" />
        <span class="hidden sm:inline">{label}</span>
      </.link>
    </div>
    """
  end

  attr :title, :string, required: true
  attr :prev, :string, required: true
  attr :today, :string, required: true
  attr :next, :string, required: true
  attr :on_today?, :boolean, default: false

  @doc "Previous / Today / Next with the visible period's title."
  def period_nav(assigns) do
    ~H"""
    <div class="flex items-center gap-2 min-w-0">
      <div class="join">
        <.link
          id="calendar-prev"
          patch={@prev}
          class="btn btn-sm btn-square join-item border-base-content/20 dark:hover:bg-base-300"
          aria-label={gettext("Previous")}
          title={gettext("Previous")}
        >
          <.icon name="hero-chevron-left" class="size-4" />
        </.link>
        <.link
          id="calendar-today"
          patch={@today}
          class={[
            "btn btn-sm join-item border-base-content/20 dark:hover:bg-base-300",
            @on_today? && "text-primary"
          ]}
        >
          {gettext("Today")}
        </.link>
        <.link
          id="calendar-next"
          patch={@next}
          class="btn btn-sm btn-square join-item border-base-content/20 dark:hover:bg-base-300"
          aria-label={gettext("Next")}
          title={gettext("Next")}
        >
          <.icon name="hero-chevron-right" class="size-4" />
        </.link>
      </div>
      <h2 id="calendar-period-title" class="text-lg font-semibold truncate">{@title}</h2>
    </div>
    """
  end

  attr :type, :atom, required: true
  attr :monitored_only, :boolean, required: true

  @doc """
  The type select and the "Monitored only" chip. LiveView only sends
  `phx-change` from inside a form; the handler just patches the URL.
  """
  def filter_form(assigns) do
    ~H"""
    <.form for={%{}} id="calendar-filter-form" phx-change="filter" class="flex items-center gap-2">
      <select
        name="type"
        aria-label={gettext("Filter by media type")}
        class="select select-sm w-auto"
      >
        <option value="all" selected={@type == :all}>{gettext("All Media")}</option>
        <option value="tv_show" selected={@type == :tv_show}>{gettext("TV Shows")}</option>
        <option value="movie" selected={@type == :movie}>{gettext("Movies")}</option>
      </select>
      <div class="filter">
        <input
          id="calendar-monitored-only"
          type="checkbox"
          name="monitored"
          value="1"
          class="btn btn-sm"
          aria-label={gettext("Monitored only")}
          checked={@monitored_only}
        />
      </div>
    </.form>
    """
  end

  @doc "A compact row of status dots explaining the item colours."
  def legend(assigns) do
    assigns = assign(assigns, :statuses, [:upcoming, :downloading, :downloaded, :missing])

    ~H"""
    <div
      id="calendar-legend"
      class="flex flex-wrap items-center gap-x-4 gap-y-1 text-xs text-base-content/70"
    >
      <span :for={status <- @statuses} class="inline-flex items-center gap-1.5">
        <.status_dot status={status} />
        {CalendarStatus.label(status)}
      </span>
      <span class="inline-flex items-center gap-1.5">
        <.icon name="hero-eye-slash" class="size-3.5" />
        {gettext("Not monitored (dimmed)")}
      </span>
    </div>
    """
  end

  ## Item building blocks

  attr :entry, CalendarEntry, required: true
  attr :class, :any, default: nil
  attr :icon_class, :string, default: "size-6"

  @doc """
  16:9 artwork for an entry: the episode still, then the show or movie
  backdrop, then the poster, then a type icon on a neutral tile.
  """
  def thumb(assigns) do
    assigns = assign(assigns, :url, artwork_url(assigns.entry))

    ~H"""
    <div class={["relative shrink-0 overflow-hidden bg-base-300 aspect-video", @class]}>
      <img
        :if={@url}
        src={@url}
        alt=""
        loading="lazy"
        class="size-full object-cover transition-transform duration-300 group-hover:scale-105"
      />
      <div :if={!@url} class="flex size-full items-center justify-center">
        <.icon name={type_icon(@entry)} class={"#{@icon_class} text-base-content/30"} />
      </div>
    </div>
    """
  end

  attr :status, :atom, required: true
  attr :class, :string, default: nil

  attr :labelled, :boolean,
    default: false,
    doc: "true where the dot is the only status indicator, so it names the status itself"

  @doc """
  A daisyUI `status` dot in the status colour. Decorative by default; with
  `labelled` it is an image named by `CalendarStatus.label/1`, which needs no
  `sr-only` text (the mobile layout sweep flags clipped `sr-only` spans).
  """
  def status_dot(assigns) do
    ~H"""
    <span
      class={["status shrink-0", status_dot_class(@status), @class]}
      role={@labelled && "img"}
      aria-label={@labelled && CalendarStatus.label(@status)}
      aria-hidden={!@labelled && "true"}
    ></span>
    """
  end

  attr :status, :atom, required: true

  @doc "A small soft badge naming the status."
  def status_badge(assigns) do
    ~H"""
    <span class={["badge badge-sm badge-soft shrink-0 gap-1.5", status_badge_class(@status)]}>
      <.status_dot status={@status} class="status-xs" />
      {CalendarStatus.label(@status)}
    </span>
    """
  end

  ## Helpers shared by the view components

  @doc "The item's DOM id: `cal-episode-12`, or with a prefix `cal-m-episode-12`."
  def item_dom_id(prefix, %CalendarEntry{type: type, id: id}), do: "#{prefix}-#{type}-#{id}"

  @doc "Unmonitored items are dimmed."
  def item_class(%CalendarEntry{monitored: monitored}), do: !monitored && "opacity-60"

  @doc "S01E03 for an episode, nil for a movie."
  def episode_code(%CalendarEntry{type: "episode"} = entry) do
    "S#{pad(entry.season_number)}E#{pad(entry.episode_number)}"
  end

  def episode_code(%CalendarEntry{}), do: nil

  @doc "The line under the title: `S01E03 - Episode title` or `Movie`."
  def subtitle(%CalendarEntry{type: "episode"} = entry) do
    case entry.title do
      title when is_binary(title) and title != "" -> "#{episode_code(entry)} - #{title}"
      _ -> episode_code(entry)
    end
  end

  def subtitle(%CalendarEntry{}), do: gettext("Movie")

  @doc "The heroicon for an entry's kind."
  def type_icon(%CalendarEntry{type: "episode"}), do: "hero-tv"
  def type_icon(%CalendarEntry{}), do: "hero-film"

  @doc "Short weekday name for `date`, localized."
  def short_weekday(date), do: Calendar.strftime(date, "%a", MydiaWeb.DateNames.strftime_opts())

  defp artwork_url(%CalendarEntry{} = entry) do
    ImageUrl.still_url(entry.still_path, "w300") ||
      ImageUrl.backdrop_url(entry.backdrop_path, "w300") ||
      ImageUrl.poster_url(entry.poster_path, "w342")
  end

  defp status_dot_class(:downloaded), do: "status-success"
  defp status_dot_class(:downloading), do: "status-info"
  defp status_dot_class(:missing), do: "status-error"
  defp status_dot_class(:upcoming), do: "bg-base-content/30"

  defp status_badge_class(:downloaded), do: "badge-success"
  defp status_badge_class(:downloading), do: "badge-info"
  defp status_badge_class(:missing), do: "badge-error"
  defp status_badge_class(:upcoming), do: nil

  defp pad(nil), do: "00"
  defp pad(n), do: n |> Integer.to_string() |> String.pad_leading(2, "0")

  attr :open?, :boolean, required: true
  attr :feed_enabled?, :boolean, required: true
  attr :feed_url, :string, default: nil

  @doc """
  The iCal subscription modal. The plaintext URL exists only in `feed_url`,
  right after generating or regenerating: the server keeps a digest, so a
  fresh mount of an enabled feed can only offer Regenerate or Turn off.

  The server owns the open state, the same way `add_config_modal` does: a
  `<dialog>` toggled through its `open` attribute, unlike one opened with
  `showModal()`, gets no native Escape handling, so the wrapper binds
  `phx-window-keydown` with `phx-key="Escape"` while the dialog is open.
  """
  def subscribe_modal(assigns) do
    ~H"""
    <div
      id="calendar-subscribe-layer"
      phx-window-keydown={@open? && "subscribe_close"}
      phx-key="Escape"
    >
      <.modal
        id="calendar-subscribe-modal"
        show={@open?}
        on_cancel={JS.push("subscribe_close")}
      >
        <:title>{gettext("Subscribe to this calendar")}</:title>
        <div class="flex flex-col gap-3">
          <p class="text-sm text-base-content/70">
            {gettext(
              "Add your release calendar to Google Calendar, Apple Calendar or any app that can subscribe to an iCal link."
            )}
          </p>

          <%= cond do %>
            <% @feed_url -> %>
              <div class="flex items-center gap-2">
                <input
                  id="feed-url"
                  type="text"
                  readonly
                  value={@feed_url}
                  aria-label={gettext("Calendar feed URL")}
                  class="input input-sm w-full font-mono"
                />
                <button
                  id="feed-copy"
                  type="button"
                  class="btn btn-sm btn-primary group"
                  data-href={@feed_url}
                  phx-click={JS.dispatch("mydia:copy-href")}
                >
                  <.icon name="hero-clipboard-document" class="w-4 h-4" />
                  <span class="group-data-[copied]:hidden">{gettext("Copy")}</span>
                  <span class="hidden group-data-[copied]:inline">{gettext("Copied")}</span>
                </button>
              </div>
              <p class="text-xs text-base-content/60">
                {gettext("This link is shown only once. Copy it now.")}
              </p>
            <% @feed_enabled? -> %>
              <p class="text-sm">
                {gettext(
                  "Your feed is on. The link is only shown when it is created, so regenerate it to get a new one."
                )}
              </p>
            <% true -> %>
              <p class="text-sm">{gettext("The feed is off. Generate a link to turn it on.")}</p>
          <% end %>

          <div role="alert" class="alert alert-warning alert-soft text-sm">
            <.icon name="hero-exclamation-triangle" class="w-4 h-4" />
            <span>
              {gettext("Anyone with this link can see your calendar. Regenerate it if it leaks.")}
            </span>
          </div>
        </div>
        <:actions>
          <button
            :if={!@feed_enabled?}
            id="feed-generate"
            type="button"
            class="btn btn-primary btn-sm"
            phx-click="feed_generate"
          >
            {gettext("Generate link")}
          </button>
          <button
            :if={@feed_enabled?}
            id="feed-regenerate"
            type="button"
            class="btn btn-sm"
            phx-click="feed_regenerate"
            data-confirm={gettext("The current link will stop working. Continue?")}
          >
            {gettext("Regenerate")}
          </button>
          <button
            :if={@feed_enabled?}
            id="feed-disable"
            type="button"
            class="btn btn-ghost btn-sm text-error"
            phx-click="feed_disable"
          >
            {gettext("Turn off")}
          </button>
        </:actions>
      </.modal>
    </div>
    """
  end
end
