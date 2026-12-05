defmodule MydiaWeb.AdminSettingsLive.ThemeComponents do
  @moduledoc """
  The Themes section and its import modal on Admin Settings. Events are
  handled by `MydiaWeb.AdminSettingsLive.ThemeEvents`; storage is
  `Mydia.Accounts.CustomThemes`.
  """
  use MydiaWeb, :html

  alias Mydia.Accounts.CustomTheme
  alias Phoenix.LiveView.JS

  @generator_url "https://daisyui.com/theme-generator/"

  attr :themes, :list, required: true, doc: "CustomTheme structs"
  attr :selections, :map, required: true, doc: "slug => how many users picked the theme"

  def themes_section(assigns) do
    assigns = assign(assigns, :generator_url, @generator_url)

    ~H"""
    <.admin_section
      id="custom-themes"
      title={gettext("Themes")}
      icon="hero-swatch"
      count={length(@themes)}
    >
      <:actions>
        <button
          id="import-theme-button"
          type="button"
          class="btn btn-sm btn-primary"
          phx-click="open_theme_import"
        >
          <.icon name="hero-arrow-up-tray" class="w-4 h-4" />
          {gettext("Import theme")}
        </button>
      </:actions>

      <p class="text-sm text-base-content/70 flex flex-wrap items-center gap-x-2 gap-y-1">
        <span>{gettext("Make a theme in the daisyUI theme generator, then paste its CSS here.")}</span>
        <a
          id="theme-generator-link"
          href={@generator_url}
          target="_blank"
          rel="noopener noreferrer"
          class="link link-primary inline-flex min-h-6 items-center gap-1"
        >
          {gettext("Open the theme generator")}
          <.icon name="hero-arrow-top-right-on-square" class="w-3.5 h-3.5" />
        </a>
      </p>

      <.admin_list id="custom-themes-list" items={@themes}>
        <:row :let={theme}>
          <.theme_row theme={theme} selections={Map.get(@selections, theme.slug, 0)} />
        </:row>
        <:empty>
          {gettext(
            "No custom themes yet. Imported themes appear in everyone's theme picker beside the built-in ones."
          )}
        </:empty>
      </.admin_list>
    </.admin_section>
    """
  end

  attr :theme, CustomTheme, required: true
  attr :selections, :integer, required: true

  defp theme_row(assigns) do
    ~H"""
    <.admin_row id={"custom-theme-#{@theme.slug}"}>
      <:title>
        <.swatches id={"custom-theme-swatches-#{@theme.slug}"} theme={@theme} />
        <span id={"custom-theme-label-#{@theme.slug}"}>{@theme.label}</span>
      </:title>
      <:descriptor>
        <span class="font-mono">{CustomTheme.theme_id(@theme)}</span>
        <span :if={@selections > 0}>
          · {ngettext("picked by %{count} user", "picked by %{count} users", @selections)}
        </span>
      </:descriptor>
      <:badges>
        <.scheme_badge scheme={@theme.scheme} />
      </:badges>
      <:actions>
        <.row_actions id={"custom-theme-actions-#{@theme.slug}"}>
          <.row_action
            id={"rename-theme-#{@theme.slug}"}
            icon="hero-pencil"
            title={gettext("Rename")}
            phx-click={
              JS.toggle(to: "#rename-theme-form-#{@theme.slug}")
              |> JS.focus(to: "#rename-theme-input-#{@theme.slug}")
            }
          />
          <a
            id={"export-theme-#{@theme.slug}"}
            href={~p"/admin/themes/#{@theme.slug}/export.css"}
            download
            class="btn btn-sm btn-ghost join-item"
            title={gettext("Export as CSS")}
            aria-label={gettext("Export as CSS")}
          >
            <.icon name="hero-arrow-down-tray" class="w-4 h-4" />
          </a>
          <.row_action
            id={"delete-theme-#{@theme.slug}"}
            icon="hero-trash"
            title={gettext("Delete")}
            destructive
            phx-click="delete_theme"
            phx-value-slug={@theme.slug}
            data-confirm={delete_confirm(@theme, @selections)}
          />
        </.row_actions>
      </:actions>
      <:body>
        <.form
          for={%{}}
          as={:theme}
          id={"rename-theme-form-#{@theme.slug}"}
          class="hidden"
          phx-submit={JS.push("rename_theme") |> JS.hide(to: "#rename-theme-form-#{@theme.slug}")}
        >
          <div class="flex flex-wrap items-end gap-2">
            <input type="hidden" name="slug" value={@theme.slug} />
            <.input
              id={"rename-theme-input-#{@theme.slug}"}
              name="theme[label]"
              value={@theme.label}
              label={gettext("Name")}
              maxlength="60"
              required
              autocomplete="off"
              container_class="flex-1 min-w-48"
              class="input input-sm w-full"
            />
            <button type="submit" class="btn btn-sm btn-primary">{gettext("Save")}</button>
            <button
              type="button"
              class="btn btn-sm btn-ghost"
              phx-click={JS.hide(to: "#rename-theme-form-#{@theme.slug}")}
            >
              {gettext("Cancel")}
            </button>
          </div>
        </.form>
      </:body>
    </.admin_row>
    """
  end

  defp delete_confirm(theme, 0) do
    gettext("Delete %{label}? Nobody has picked it.", label: theme.label)
  end

  defp delete_confirm(theme, count) do
    ngettext(
      "Delete %{label}? %{count} user has picked it and will go back to the default theme.",
      "Delete %{label}? %{count} users have picked it and will go back to the default theme.",
      count,
      label: theme.label
    )
  end

  attr :id, :string, required: true
  attr :theme, :any, required: true, doc: "a CustomTheme or an Import.Result"

  # The variables are set inline, so this works for a saved theme and for an
  # unsaved preview alike: an unsaved theme has no rule in the root stylesheet.
  defp swatches(assigns) do
    ~H"""
    <span
      id={@id}
      class="inline-flex shrink-0 rounded-full border border-base-content/20 overflow-hidden"
      style={
        MydiaWeb.Layouts.custom_theme_declarations(scheme_string(@theme.scheme), @theme.variables)
      }
      aria-hidden="true"
    >
      <span class="w-3.5 h-5 bg-base-100"></span>
      <span class="w-3.5 h-5 bg-primary"></span>
      <span class="w-3.5 h-5 bg-secondary"></span>
      <span class="w-3.5 h-5 bg-accent"></span>
    </span>
    """
  end

  attr :scheme, :any, required: true

  defp scheme_badge(assigns) do
    assigns = assign(assigns, :scheme, scheme_string(assigns.scheme))

    ~H"""
    <span class="badge badge-sm badge-outline gap-1">
      <.icon name={if(@scheme == "dark", do: "hero-moon", else: "hero-sun")} class="w-3 h-3" />
      {if(@scheme == "dark", do: gettext("Dark"), else: gettext("Light"))}
    </span>
    """
  end

  defp scheme_string(scheme) when is_atom(scheme), do: Atom.to_string(scheme)
  defp scheme_string(scheme), do: scheme

  @doc """
  The import modal: paste or upload, then a live preview of the parsed theme,
  its problems, what was ignored, and a Replace prompt when the name is taken.
  """
  attr :form, Phoenix.HTML.Form, required: true
  attr :upload, Phoenix.LiveView.UploadConfig, required: true
  attr :preview, :any, default: nil, doc: "an Import.Result or nil"
  attr :errors, :list, default: []
  attr :collision, MydiaWeb.AdminSettingsLive.ThemeCollision, default: nil

  attr :upload_rev, :integer,
    default: 0,
    doc: "bumped per finished upload; a new textarea id makes a focused textarea take the file"

  def import_modal(assigns) do
    ~H"""
    <.admin_modal
      id="import-theme-modal"
      icon="hero-swatch"
      title={gettext("Import theme")}
      subtitle={gettext("A daisyUI theme, pasted or as a .css file")}
      on_close="close_theme_import"
    >
      <.form
        for={@form}
        id="import-theme-form"
        phx-change="validate_theme_import"
        phx-submit="save_theme_import"
        class="space-y-4"
      >
        <%!-- LiveView never patches the value of a focused input, so the id
             changes per upload: the browser gets a fresh textarea holding the
             uploaded CSS instead of keeping the text it had. --%>
        <.input
          field={@form[:css]}
          id={"import-theme-css-#{@upload_rev}"}
          type="textarea"
          label={gettext("Theme CSS")}
          rows="9"
          spellcheck="false"
          autocomplete="off"
          phx-debounce="300"
          placeholder={~s(@plugin "daisyui/theme" {\n  name: "mytheme";\n  ...\n})}
          class="w-full textarea font-mono text-xs leading-relaxed bg-base-200/50 focus:bg-base-100"
        />

        <div class="space-y-1">
          <span class="text-sm font-medium text-base-content/80">
            {gettext("Or upload a .css file")}
          </span>
          <.live_file_input
            upload={@upload}
            class="file-input file-input-bordered file-input-sm w-full"
          />
          <p class="text-xs text-base-content/60">
            {gettext("An uploaded file is used instead of the pasted text. 64 KB at most.")}
          </p>
          <p :for={err <- upload_errors(@upload)} class="text-xs text-error">
            {upload_error_message(err)}
          </p>
          <div
            :for={entry <- @upload.entries}
            :if={upload_errors(@upload, entry) != []}
            id={"theme-upload-entry-#{entry.ref}"}
            class="flex items-center justify-between gap-2"
          >
            <p class="text-xs text-error">
              {entry.client_name}: {Enum.map_join(
                upload_errors(@upload, entry),
                " ",
                &upload_error_message/1
              )}
            </p>
            <button
              type="button"
              id={"cancel-theme-upload-#{entry.ref}"}
              class="btn btn-ghost btn-xs"
              phx-click="cancel_theme_upload"
              phx-value-ref={entry.ref}
            >
              {gettext("Remove")}
            </button>
          </div>
        </div>

        <div :if={@errors != []} id="import-theme-errors" class="alert alert-error items-start">
          <.icon name="hero-exclamation-circle" class="w-5 h-5 shrink-0" />
          <div class="text-sm">
            <p class="font-semibold">{gettext("This theme cannot be imported")}</p>
            <ul class="list-disc ms-4 mt-1 space-y-0.5">
              <li :for={error <- @errors}>{error}</li>
            </ul>
          </div>
        </div>

        <div :if={@collision} id="import-theme-collision" class="alert alert-warning">
          <.icon name="hero-exclamation-triangle" class="w-5 h-5 shrink-0" />
          <span class="text-sm">
            {gettext("A theme called %{label} already exists. Replace it with this one?",
              label: @collision.result.label
            )}
          </span>
          <button
            id="replace-theme-button"
            type="button"
            class="btn btn-sm btn-warning"
            phx-click="replace_theme"
          >
            {gettext("Replace")}
          </button>
        </div>

        <.preview :if={@preview} result={@preview} />

        <.admin_modal_actions>
          <button type="button" class="btn btn-ghost" phx-click="close_theme_import">
            {gettext("Cancel")}
          </button>
          <button id="import-theme-save" type="submit" class="btn btn-primary">
            {gettext("Import")}
          </button>
        </.admin_modal_actions>
      </.form>
    </.admin_modal>
    """
  end

  attr :result, :any, required: true

  defp preview(assigns) do
    ~H"""
    <div class="space-y-2">
      <div class="flex items-center justify-between gap-2">
        <span class="text-sm font-medium text-base-content/80">{gettext("Preview")}</span>
        <.scheme_badge scheme={@result.scheme} />
      </div>
      <div
        id="import-theme-preview"
        data-theme={"custom-#{@result.slug}"}
        style={
          MydiaWeb.Layouts.custom_theme_declarations(scheme_string(@result.scheme), @result.variables)
        }
        class="rounded-box border border-base-300 bg-base-100 text-base-content p-4 space-y-3"
      >
        <div class="flex items-center justify-between gap-2">
          <h4 class="font-semibold [overflow-wrap:anywhere]">{@result.label}</h4>
          <span class="badge badge-primary badge-sm">{gettext("New")}</span>
        </div>
        <p class="text-sm text-base-content/70">
          {gettext("Body text sits on the base colour. Buttons, badges and links use the accents.")}
        </p>
        <div class="flex flex-wrap gap-2">
          <span class="btn btn-sm btn-primary pointer-events-none">{gettext("Primary")}</span>
          <span class="btn btn-sm btn-secondary pointer-events-none">{gettext("Secondary")}</span>
          <span class="btn btn-sm btn-accent pointer-events-none">{gettext("Accent")}</span>
        </div>
        <div class="flex flex-wrap gap-2 rounded-field bg-base-200 p-2">
          <span class="badge badge-outline badge-sm font-mono">{"custom-" <> @result.slug}</span>
          <span class="badge badge-ghost badge-sm">{@result.base}</span>
        </div>
      </div>
      <div
        :if={@result.ignored != []}
        id="import-theme-ignored"
        class="alert alert-info items-start text-sm"
      >
        <.icon name="hero-information-circle" class="w-5 h-5 shrink-0" />
        <span>
          {gettext(
            "Only daisyUI theme variables are imported. These were ignored: %{names}",
            names: Enum.join(@result.ignored, ", ")
          )}
        </span>
      </div>
    </div>
    """
  end

  defp upload_error_message(:too_large), do: gettext("The file is larger than 64 KB.")
  defp upload_error_message(:not_accepted), do: gettext("Only .css files can be imported.")
  defp upload_error_message(:too_many_files), do: gettext("Choose one file.")
  defp upload_error_message(_), do: gettext("The file could not be uploaded.")
end
