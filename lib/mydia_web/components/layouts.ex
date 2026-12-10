defmodule MydiaWeb.Layouts do
  @moduledoc """
  This module holds layouts and related functionality
  used by your application.
  """
  use MydiaWeb, :html

  import MydiaWeb.FlashComponents
  import MydiaWeb.SidebarComponents

  alias Mydia.Accounts.Authorization
  alias Mydia.Accounts.Themes
  alias MydiaWeb.FeedbackComponents

  # Embed all files in layouts/* within this module.
  # The default root.html.heex file contains the HTML
  # skeleton of your application, namely HTML headers
  # and other static content.
  embed_templates "layouts/*"

  @doc """
  Renders your app layout.

  This function is typically invoked from every template,
  and it often contains your application menu, sidebar,
  or similar.

  Navigation counts (movie_count, tv_show_count, downloads_count, pending_requests_count)
  are automatically loaded by the :load_navigation_data on_mount hook in all authenticated LiveViews.
  Templates should pass these through to the layout component.

  ## Examples

      <Layouts.app {assigns}>
        <h1>Content</h1>
      </Layouts.app>

  """
  attr :flash, :map, required: true, doc: "the map of flash messages"

  attr :current_scope, :map,
    default: nil,
    doc: "the current [scope](https://hexdocs.pm/phoenix/scopes.html)"

  attr :current_user, :map, default: nil, doc: "the currently authenticated user"
  attr :movie_count, :integer, default: 0, doc: "number of movies in library"
  attr :tv_show_count, :integer, default: 0, doc: "number of TV shows in library"
  attr :sections, :list, default: [], doc: "collections the user pinned to the sidebar"
  attr :downloads_count, :integer, default: 0, doc: "number of active downloads"
  attr :pending_requests_count, :integer, default: 0, doc: "number of pending requests"

  attr :import_candidate_group_count, :integer,
    default: 0,
    doc: "number of pending import candidate groups awaiting review"

  attr :executing_jobs, :list, default: [], doc: "list of currently executing background jobs"
  attr :plugin_nav, :list, default: [], doc: "enabled plugin pages for the sidebar"
  attr :feedback_enabled?, :boolean, default: false, doc: "whether to render feedback UI"
  attr :show_feedback_modal, :boolean, default: false, doc: "whether the feedback modal is open"
  attr :feedback_form, :any, default: nil, doc: "feedback form state"

  attr :changelog_notice, :map,
    default: nil,
    doc: "unread release notes, as %{version: String.t(), older_count: non_neg_integer()}"

  attr :hide_player, :boolean,
    default: false,
    doc: "when true, suppress the player entry points in the sidebar and mobile dock"

  attr :current_path, :string,
    default: nil,
    doc: "the current request path for active nav highlighting"

  attr :health_alerts, :list,
    default: [],
    doc: "fatal `Mydia.Health.Alert`s, set for admins by :load_navigation_data"

  attr :health_alerts_now, :any,
    default: nil,
    doc: "the clock alert durations are measured to, ticked every minute"

  slot :inner_block, required: true

  def app(assigns) do
    # Navigation counts are loaded by the :load_navigation_data on_mount hook
    # in the LiveView session (see router.ex and user_auth.ex)

    ~H"""
    <div class="drawer lg:drawer-open">
      <%!-- The drawer's open state lives only in the browser. Without ignore,
           every layout re-render (jobs status, page timers) resets it to the
           server's unchecked markup and the drawer closes by itself. --%>
      <input id="main-drawer" type="checkbox" class="drawer-toggle" phx-update="ignore" />

      <div class="drawer-content flex flex-col">
        <%!-- Mobile header with menu button --%>
        <header
          id="mobile-header"
          class="lg:hidden sticky top-0 z-30 navbar pt-[calc(0.5rem+env(safe-area-inset-top,0px))] bg-base-300/95 backdrop-blur border-b border-base-content/10"
        >
          <div class="flex-none">
            <label for="main-drawer" class="btn btn-square btn-ghost">
              <.icon name="hero-bars-3" class="w-6 h-6" />
            </label>
          </div>
          <div class="flex-1 flex items-center gap-2">
            <img src={~p"/images/logo.svg"} alt="" class="w-7 h-7" />
            <h1 class="flex items-center">
              <span class="sr-only">Mydia</span>
              <.wordmark class="h-6 w-auto" />
            </h1>
          </div>
          <div class="flex-none">
            <.theme_toggle />
          </div>
        </header>

        <%!-- Main content area. The bottom padding clears the floating mobile
             dock (shown below lg) plus the home-indicator inset. It is set
             apart from the other sides because `sm:p-4`/`md:p-6` used to
             override it, leaving 16-24px under the dock on tablets (#1189). --%>
        <main class="flex-1 px-3 pt-3 sm:px-4 sm:pt-4 md:px-6 md:pt-6 lg:p-8 pb-[calc(6rem+env(safe-area-inset-bottom,0px))]">
          <div
            :if={@changelog_notice}
            id="changelog-banner"
            class="alert alert-info mb-4 sm:mb-6 flex flex-col sm:flex-row sm:items-center gap-3"
          >
            <div class="flex items-center gap-2 flex-1">
              <.icon name="hero-sparkles" class="w-5 h-5 shrink-0" />
              <span>
                {gettext("New in Mydia v%{version}", version: @changelog_notice.version)}
                <span :if={@changelog_notice.older_count > 0} class="opacity-70">
                  {earlier_releases_label(@changelog_notice.older_count)}
                </span>
              </span>
            </div>
            <div class="flex items-center gap-2">
              <.link navigate={~p"/changelog"} class="btn btn-sm btn-neutral">
                {gettext("See what's new")}
              </.link>
              <button
                id="changelog-dismiss"
                type="button"
                phx-click="dismiss_changelog"
                class="btn btn-sm btn-ghost btn-square"
                aria-label={gettext("Dismiss")}
              >
                <.icon name="hero-x-mark" class="w-4 h-4" />
              </button>
            </div>
          </div>
          {render_slot(@inner_block)}
        </main>
        <.mobile_dock current_user={@current_user} current_path={@current_path} />
      </div>

      <%!-- Sidebar --%>
      <div class="drawer-side z-40">
        <label for="main-drawer" aria-label={gettext("Close sidebar")} class="drawer-overlay"></label>

        <aside class="flex flex-col w-64 h-full bg-base-300">
          <%!-- Logo and branding --%>
          <div
            id="sidebar-brand"
            class="px-4 pb-4 pt-[calc(1rem+env(safe-area-inset-top,0px))] border-b border-base-300"
          >
            <div class="flex items-center justify-between">
              <div class="flex items-center gap-2">
                <img src={~p"/images/logo.svg"} alt="" class="w-8 h-8" />
                <h1 class="flex items-center">
                  <span class="sr-only">Mydia</span>
                  <.wordmark class="h-7 w-auto" />
                </h1>
              </div>
              <a
                :if={!@hide_player and Mydia.Player.enabled?()}
                id="sidebar-player-link"
                href="/player"
                class="btn btn-primary btn-sm gap-1.5 rounded-full shadow-sm hover:shadow-md transition-shadow"
                title={gettext("Open Player")}
              >
                <.icon name="hero-play-solid" class="w-4 h-4" />
                <span class="text-sm font-semibold">{gettext("Player")}</span>
              </a>
            </div>
          </div>

          <.health_alert_banner alerts={@health_alerts} now={@health_alerts_now} />

          <%!-- Navigation menu --%>
          <nav class="flex-1 min-h-0 overflow-y-auto">
            <ul class="menu w-full space-y-1 px-2 pt-4 pb-6">
              <.nav_item
                id="nav-home"
                path="/"
                icon="hero-home"
                label={gettext("Home")}
                current_path={@current_path}
                exact
              />
              <.nav_item
                id="nav-discover"
                path="/discover"
                icon="hero-sparkles"
                label={gettext("Discover")}
                current_path={@current_path}
              />
              <.nav_item
                :if={Authorization.can_submit_request?(@current_user)}
                id="nav-my-requests"
                path="/requests"
                icon="hero-queue-list"
                label={gettext("My Requests")}
                current_path={@current_path}
                exact
              />

              <.nav_title id="nav-title-library" label={gettext("Library")}>
                <:action>
                  <.link
                    id="nav-add-section"
                    navigate={~p"/sections/new"}
                    class="btn btn-ghost btn-xs btn-square"
                    aria-label={gettext("Add section")}
                    title={gettext("Add section")}
                  >
                    <.icon name="hero-plus" class="w-4 h-4" />
                  </.link>
                </:action>
              </.nav_title>
              <.nav_item
                path="/movies"
                icon="hero-film"
                label={gettext("Movies")}
                current_path={@current_path}
                count={@movie_count}
                count_id="nav-movie-count"
              />
              <.nav_item
                path="/tv"
                icon="hero-tv"
                label={gettext("TV Shows")}
                current_path={@current_path}
                count={@tv_show_count}
                count_id="nav-tv-count"
              />
              <.nav_item
                :for={section <- @sections}
                id={"nav-section-#{section.id}"}
                path={~p"/sections/#{section.id}"}
                icon={section.sidebar_icon || "hero-squares-2x2"}
                label={section.name}
                current_path={@current_path}
                count={section.item_count}
                count_id={"nav-section-count-#{section.id}"}
              />
              <.nav_item
                path="/collections"
                icon="hero-folder"
                label={gettext("Collections")}
                current_path={@current_path}
              />
              <.nav_item
                path="/calendar"
                icon="hero-calendar"
                label={gettext("Calendar")}
                current_path={@current_path}
              />

              <.nav_item
                :for={page <- @plugin_nav}
                id={"plugin-nav-#{page.slug}"}
                path={"/plugins/#{page.slug}"}
                icon={page.icon}
                label={page.title}
                current_path={@current_path}
              />

              <%= if Authorization.can_update_media?(@current_user) do %>
                <.nav_title id="nav-title-acquisition" label={gettext("Acquisition")} />
                <.nav_item
                  path="/search"
                  icon="hero-magnifying-glass"
                  label={gettext("Search")}
                  current_path={@current_path}
                />
                <.nav_item
                  path="/downloads"
                  icon="hero-arrow-down-tray"
                  label={gettext("Downloads")}
                  current_path={@current_path}
                  badge={@downloads_count}
                  badge_id="nav-downloads-badge"
                />
                <.nav_item
                  path="/import"
                  icon="hero-inbox-stack"
                  label={gettext("Import")}
                  current_path={@current_path}
                  badge={@import_candidate_group_count}
                  badge_id="nav-import-badge"
                />
                <.nav_item
                  :if={
                    Authorization.is_admin?(@current_user) and
                      Mydia.ImportLists.FeatureFlags.enabled?()
                  }
                  id="nav-import-lists"
                  path={~p"/admin/import-lists"}
                  icon="hero-arrow-down-on-square-stack"
                  label={gettext("Import Lists")}
                  current_path={@current_path}
                />
                <.nav_item
                  path="/activity"
                  icon="hero-clock"
                  label={gettext("Activity")}
                  current_path={@current_path}
                />
              <% end %>

              <%= if Authorization.is_admin?(@current_user) do %>
                <.nav_title id="nav-title-admin" label={gettext("Admin")} />
                <.admin_nav
                  current_path={@current_path}
                  pending_requests_count={@pending_requests_count}
                />
              <% end %>
            </ul>
            <%!-- Bottom fade, so a list cut off by the footer reads as one
                  that continues. Sticky inside the scroller, it rides the
                  bottom edge until the list's end scrolls up to meet it, where
                  it covers only the list's pb-6. --%>
            <div
              id="sidebar-nav-fade"
              aria-hidden="true"
              class="pointer-events-none sticky bottom-0 -mt-6 h-6 bg-gradient-to-t from-base-300"
            >
            </div>
          </nav>

          <.running_jobs
            :if={Authorization.is_admin?(@current_user)}
            executing_jobs={@executing_jobs}
          />

          <.account_menu
            :if={@current_user}
            current_user={@current_user}
            current_path={@current_path}
            feedback_enabled?={@feedback_enabled?}
            changelog_notice={@changelog_notice}
          />
        </aside>
      </div>
    </div>

    <FeedbackComponents.feedback_modal
      :if={@feedback_enabled? && @feedback_form}
      id="feedback-modal"
      form={@feedback_form}
      show={@show_feedback_modal}
    />

    <.flash_group flash={@flash} />
    """
  end

  @doc """
  The Mydia wordmark, drawn from `design/brand/mydia-wordmark.svg`.

  The name is never typed in a font next to the mark (design/brand/README.md,
  "Wordmark"). The strokes take `currentColor`, so the wordmark follows every
  theme. It is decorative: put the name in a visually hidden element beside
  it for screen readers.
  """
  attr :class, :any, default: nil

  def wordmark(assigns) do
    ~H"""
    <svg
      viewBox="0 0 610 230"
      aria-hidden="true"
      focusable="false"
      class={["text-base-content", @class]}
    >
      <g
        transform="translate(16 0)"
        fill="none"
        stroke="currentColor"
        stroke-width="22"
        stroke-linecap="round"
        stroke-linejoin="round"
      >
        <path d="M11 100V190M11 128A28 28 0 0 1 67 128V190M67 128A28 28 0 0 1 123 128V190" />
        <path d="M175 100V150A28 28 0 0 0 231 150V100M231 100V196A30 30 0 0 1 177 214" />
        <circle cx="328" cy="145" r="45" />
        <path d="M373 40V190" />
        <path d="M425 104V190" />
        <circle cx="522" cy="145" r="45" />
        <path d="M567 100V190" />
        <circle cx="425" cy="62" r="13" fill="currentColor" stroke="none" />
      </g>
    </svg>
    """
  end

  @doc """
  Shows the flash group with standard titles and content.

  ## Examples

      <.flash_group flash={@flash} />
  """
  attr :flash, :map, required: true, doc: "the map of flash messages"
  attr :id, :string, default: "flash-group", doc: "the optional id of flash container"

  def flash_group(assigns) do
    ~H"""
    <%!-- z-[1000] clears daisyUI's .modal (999) so a toast raised from inside a
         dialog stays clickable. pointer-events-none keeps the empty, padded
         container from eating clicks on the header beneath it. --%>
    <div
      id={@id}
      aria-live="polite"
      class="toast toast-top toast-end z-[1000] pointer-events-none"
    >
      <.flash kind={:info} flash={@flash} />
      <.flash kind={:error} flash={@flash} />

      <.flash
        id="client-error"
        kind={:error}
        dismiss_after={nil}
        title={gettext("We can't find the internet")}
        phx-disconnected={show(".phx-client-error #client-error") |> JS.remove_attribute("hidden")}
        phx-connected={hide("#client-error") |> JS.set_attribute({"hidden", ""})}
        hidden
      >
        {gettext("Attempting to reconnect")}
        <.icon name="hero-arrow-path" class="ml-1 size-3 motion-safe:animate-spin" />
      </.flash>

      <.flash
        id="server-error"
        kind={:error}
        dismiss_after={nil}
        title={gettext("Something went wrong!")}
        phx-disconnected={show(".phx-server-error #server-error") |> JS.remove_attribute("hidden")}
        phx-connected={hide("#server-error") |> JS.set_attribute({"hidden", ""})}
        hidden
      >
        {gettext("Attempting to reconnect")}
        <.icon name="hero-arrow-path" class="ml-1 size-3 motion-safe:animate-spin" />
      </.flash>
    </div>
    """
  end

  @doc """
  Theme attributes for the root `<html>` tag.

  A fixed mode gets `data-theme` and its background on the server, so the
  first paint is right. In system mode only the browser knows the OS scheme,
  so the inline script in root.html.heex picks a slot before paint. The
  background defaults to the dark slot there, matching the old launch colour.
  `data-theme-source="default"` tells that script no user was resolved, so
  it may use the browser's last-known choice instead.
  `data-custom-light-themes` and `data-custom-dark-themes` list the custom
  theme ids that have CSS on this page, by scheme, so that script can refuse
  a remembered custom theme that has since been deleted, or replaced by one
  of the other scheme.
  """
  def theme_html_attrs(selection) do
    {source, selection} =
      case selection do
        %Themes.Selection{} -> {"user", selection}
        nil -> {"default", Themes.default_selection()}
      end

    active = Themes.active(selection)

    rules = custom_theme_rules()

    [
      "data-custom-light-themes": custom_ids(rules, "light"),
      "data-custom-dark-themes": custom_ids(rules, "dark"),
      "data-theme-source": source,
      "data-theme-mode": selection.mode,
      "data-light-theme": selection.light.id,
      "data-dark-theme": selection.dark.id,
      "data-light-base": selection.light.base,
      "data-dark-base": selection.dark.base,
      "data-theme": active && active.id,
      "data-color-scheme": active && Atom.to_string(active.scheme),
      "data-radius": if(selection.radius != "theme", do: selection.radius),
      style: "background-color: #{(active || selection.dark).base}"
    ]
  end

  defp custom_ids(rules, scheme) do
    case for({id, ^scheme, _rule} <- rules, do: id) do
      [] -> nil
      ids -> Enum.join(ids, " ")
    end
  end

  @custom_slug ~r/\A[a-z0-9]+(-[a-z0-9]+)*\z/

  @doc """
  The stylesheet for every imported custom theme, or nothing when there are none.

  Values are re-validated on every render, the names come from a fixed list and
  the slug from its format check, so nothing else reaches the page.
  """
  def custom_theme_styles(assigns) do
    css = custom_theme_rules() |> Enum.map_join("\n", &elem(&1, 2))

    assigns = assign(assigns, :css, css)

    ~H"""
    <style :if={@css != ""} id="custom-themes-css">
      <%= Phoenix.HTML.raw(@css) %>
    </style>
    """
  end

  # `{theme_id, scheme, css_rule}` for every custom theme that gets CSS. The import cap
  # keeps the list at `CustomThemes.max_themes/0`; the `take` is a backstop.
  # theme_html_attrs/1 lists these ids so the pre-paint script never restores
  # a theme that has no rule.
  defp custom_theme_rules do
    Mydia.Accounts.CustomThemes.list()
    |> Enum.take(Mydia.Accounts.CustomThemes.max_themes())
    |> Enum.map(&custom_theme_rule/1)
    |> Enum.reject(&is_nil/1)
  end

  defp custom_theme_rule(%{slug: slug, scheme: scheme, variables: variables}) do
    if is_binary(slug) and Regex.match?(@custom_slug, slug) and is_map(variables) do
      id = "custom-" <> slug
      rule = ~s([data-theme="#{id}"]{) <> custom_theme_declarations(scheme, variables) <> "}"

      if String.contains?(rule, "<"), do: nil, else: {id, scheme, rule}
    end
  end

  @doc """
  The declarations for one custom theme, `color-scheme:dark;--name:value;...`.

  Variables follow the canonical order and only validated values are emitted.
  """
  @spec custom_theme_declarations(String.t() | nil, map()) :: String.t()
  def custom_theme_declarations(scheme, variables) when is_map(variables) do
    scheme_css = if scheme in ["light", "dark"], do: "color-scheme:#{scheme};", else: ""

    vars_css =
      for name <- Mydia.Accounts.Themes.Import.variables(),
          value = Map.get(variables, name),
          is_binary(value),
          Mydia.Accounts.Themes.Import.valid_value?(name, value),
          into: "",
          do: "#{name}:#{value};"

    scheme_css <> vars_css
  end

  @doc "The browser chrome colour: one per OS scheme in system mode, else the active theme's."
  attr :selection, :any, default: nil

  def theme_color_meta(assigns) do
    selection = assigns.selection || Themes.default_selection()
    assigns = assign(assigns, selection: selection, active: Themes.active(selection))

    ~H"""
    <%= if @active do %>
      <meta name="theme-color" content={@active.base} />
    <% else %>
      <meta name="theme-color" media="(prefers-color-scheme: light)" content={@selection.light.base} />
      <meta name="theme-color" media="(prefers-color-scheme: dark)" content={@selection.dark.base} />
    <% end %>
    """
  end

  @doc """
  System, light or dark mode switch. Saved per user by the theme hook in MydiaWeb.Live.UserAuth.
  """
  attr :id, :string, default: "theme-toggle"

  def theme_toggle(assigns) do
    ~H"""
    <div
      id={@id}
      class="relative flex flex-row items-center border-2 border-base-300 bg-base-300 rounded-full"
      phx-hook="ThemeToggle"
    >
      <div
        class="theme-indicator absolute w-1/3 h-full rounded-full border-1 border-base-200 bg-base-100 brightness-200 transition-[left] duration-200"
        style="left: 0"
      />

      <button
        class="relative flex p-2 cursor-pointer w-1/3 justify-center z-10"
        type="button"
        phx-click="set_theme_mode"
        phx-value-mode="system"
        title={gettext("System theme")}
      >
        <.icon name="hero-computer-desktop-micro" class="size-4 opacity-75 hover:opacity-100" />
      </button>

      <button
        class="relative flex p-2 cursor-pointer w-1/3 justify-center z-10"
        type="button"
        phx-click="set_theme_mode"
        phx-value-mode="light"
        title={gettext("Light theme")}
      >
        <.icon name="hero-sun-micro" class="size-4 opacity-75 hover:opacity-100" />
      </button>

      <button
        class="relative flex p-2 cursor-pointer w-1/3 justify-center z-10"
        type="button"
        phx-click="set_theme_mode"
        phx-value-mode="dark"
        title={gettext("Dark theme")}
      >
        <.icon name="hero-moon-micro" class="size-4 opacity-75 hover:opacity-100" />
      </button>
    </div>
    """
  end

  @doc """
  Mobile navigation dock that appears at the bottom of the screen on mobile devices.

  Provides quick access to primary navigation items with smooth transitions.
  Hidden on desktop/tablet screen sizes.
  """
  attr :current_user, :map, default: nil, doc: "the currently authenticated user"
  attr :current_path, :string, default: nil, doc: "the current request path"

  def mobile_dock(assigns) do
    ~H"""
    <nav
      id="mobile-dock"
      phx-hook="DockNav"
      class={[
        "lg:hidden fixed z-50 left-3 right-3",
        "bottom-[calc(0.75rem+env(safe-area-inset-bottom,0px))]",
        "flex items-center justify-around",
        "rounded-2xl px-1 py-2",
        "transition-[opacity,visibility] duration-200 ease-out",
        "bg-base-100/60 backdrop-blur-3xl backdrop-saturate-150",
        "border border-white/20",
        "shadow-[0_8px_32px_rgba(0,0,0,0.12),inset_0_1px_0_rgba(255,255,255,0.2)]"
      ]}
    >
      <div
        id="dock-indicator"
        class="fixed rounded-xl bg-primary/10 pointer-events-none transition-all duration-300 ease-in-out"
        style="opacity:0"
      >
      </div>

      <.dock_link
        path="/"
        current_path={@current_path}
        icon="hero-home"
        label={gettext("Home")}
        exact
      />
      <.dock_link
        path="/discover"
        current_path={@current_path}
        icon="hero-sparkles"
        label={gettext("Discover")}
      />

      <%= if @current_user && @current_user.role == "guest" do %>
        <.dock_link
          path="/requests"
          current_path={@current_path}
          icon="hero-queue-list"
          label={gettext("Requests")}
        />
      <% else %>
        <.dock_link
          path="/movies"
          current_path={@current_path}
          icon="hero-film"
          label={gettext("Movies")}
        />
        <.dock_link path="/tv" current_path={@current_path} icon="hero-tv" label={gettext("TV")} />
        <.dock_link
          path="/downloads"
          current_path={@current_path}
          icon="hero-arrow-down-tray"
          label={gettext("Downloads")}
        />
      <% end %>
    </nav>
    """
  end

  attr :path, :string, required: true
  attr :current_path, :string, default: nil
  attr :icon, :string, required: true
  attr :label, :string, required: true
  attr :exact, :boolean, default: false

  defp dock_link(assigns) do
    assigns =
      assign(assigns, :active?, nav_active?(assigns.current_path, assigns.path, assigns.exact))

    ~H"""
    <.link
      navigate={@path}
      data-dock-link
      data-active={@active? && "true"}
      class={[
        "flex flex-col items-center justify-center flex-1 min-w-0 sm:flex-none sm:min-w-[52px] py-1.5 rounded-xl",
        "transition-[color,opacity] duration-300 ease-in-out relative z-10",
        if(@active?,
          do: "text-primary opacity-100",
          else: "opacity-50 hover:opacity-80"
        )
      ]}
    >
      <.icon name={@icon} class="size-5" />
      <span class="text-xs mt-0.5 max-w-full truncate">{@label}</span>
    </.link>
    """
  end

  defp earlier_releases_label(count) do
    ngettext("and %{count} earlier release", "and %{count} earlier releases", count)
  end
end
