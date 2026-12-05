defmodule MydiaWeb.AdminSettingsLive.ThemeEvents do
  @moduledoc """
  The socket side of the Themes section of Admin Settings: the import modal
  (paste or upload, live preview, collision prompt), rename and delete. Split
  out of `MydiaWeb.AdminSettingsLive.Index` to keep that file readable; storing
  themes is `Mydia.Accounts.CustomThemes`.
  """
  use Gettext, backend: MydiaWeb.Gettext

  import Phoenix.Component, only: [assign: 3, to_form: 2]

  import Phoenix.LiveView,
    only: [
      allow_upload: 3,
      cancel_upload: 3,
      consume_uploaded_entry: 3,
      put_flash: 3
    ]

  alias Mydia.Accounts.CustomTheme
  alias Mydia.Accounts.CustomThemes
  alias Mydia.Accounts.Themes.Import
  alias MydiaWeb.AdminSettingsLive.ThemeCollision

  @events ~w(open_theme_import close_theme_import validate_theme_import save_theme_import cancel_theme_upload replace_theme rename_theme delete_theme)

  @doc "The events `handle_event/3` answers."
  def events, do: @events

  @doc "Assigns the theme list, the closed modal and the `:theme_file` upload."
  def mount(socket) do
    socket
    |> allow_upload(:theme_file,
      accept: ~w(.css),
      max_entries: 1,
      max_file_size: 65_536,
      auto_upload: true,
      progress: &__MODULE__.handle_upload_progress/3
    )
    |> reset_modal()
    |> assign(:show_theme_modal, false)
    |> assign(:theme_upload_rev, 0)
    |> assign_themes()
  end

  @doc "Handles a theme event and returns the socket."
  def handle_event("open_theme_import", _params, socket) do
    socket |> reset_modal() |> assign(:show_theme_modal, true)
  end

  def handle_event("close_theme_import", _params, socket) do
    socket |> cancel_uploads() |> reset_modal() |> assign(:show_theme_modal, false)
  end

  def handle_event("validate_theme_import", params, socket) do
    css = css_param(params)

    socket =
      socket
      |> assign(:theme_form, form(css))
      |> forget_upload_unless_same(css)

    case String.trim(css) do
      "" -> preview(socket, nil, [])
      _ -> preview_parse(socket, css)
    end
  end

  def handle_event("save_theme_import", params, socket) do
    # After an upload the server's copy is what was previewed; a focused
    # textarea can still submit the text it held before the upload.
    css = socket.assigns.theme_uploaded_css || css_param(params)

    if String.trim(css) == "" do
      preview(socket, nil, [gettext("Paste a theme's CSS or choose a .css file.")])
    else
      socket |> assign(:theme_form, form(css)) |> store(css, [])
    end
  end

  # A rejected file keeps its error on the form, and the browser refuses to
  # submit a form whose upload has errors, so the admin needs a way to drop it.
  def handle_event("cancel_theme_upload", %{"ref" => ref}, socket) do
    cancel_upload(socket, :theme_file, ref)
  end

  def handle_event("replace_theme", _params, socket) do
    case socket.assigns.theme_collision do
      nil -> socket
      %ThemeCollision{css: css} -> store(socket, css, replace: true)
    end
  end

  def handle_event("rename_theme", %{"slug" => slug} = params, socket) do
    label = params |> Map.get("theme", %{}) |> Map.get("label", "") |> String.trim()

    with %{} = theme <- CustomThemes.get_by_slug(slug),
         {:ok, renamed} <- CustomThemes.rename(theme, label) do
      socket
      |> assign_themes()
      |> put_flash(:info, gettext("Renamed to %{label}", label: renamed.label))
    else
      nil ->
        assign_themes(socket)

      {:error, %Ecto.Changeset{} = changeset} ->
        socket
        |> assign_themes()
        |> put_flash(:error, Enum.join(changeset_errors(changeset), " "))
    end
  end

  def handle_event("delete_theme", %{"slug" => slug}, socket) do
    case CustomThemes.get_by_slug(slug) do
      nil ->
        assign_themes(socket)

      theme ->
        # Another admin may delete it between the lookup and here; either way
        # it is gone, so refresh the list.
        case CustomThemes.delete(theme) do
          {:ok, _} ->
            socket
            |> assign_themes()
            |> put_flash(:info, gettext("Deleted %{label}", label: theme.label))

          {:error, _} ->
            assign_themes(socket)
        end
    end
  end

  # One preference read per list change keeps the delete prompt honest.
  defp assign_themes(socket) do
    themes = CustomThemes.list()
    counts = CustomThemes.selection_counts()

    socket
    |> assign(:custom_themes, themes)
    |> assign(
      :custom_theme_selections,
      Map.new(themes, &{&1.slug, Map.get(counts, CustomTheme.theme_id(&1), 0)})
    )
  end

  defp reset_modal(socket) do
    socket
    |> assign(:theme_form, form(""))
    |> assign(:theme_preview, nil)
    |> assign(:theme_errors, [])
    |> assign(:theme_collision, nil)
    |> assign(:theme_uploaded_css, nil)
  end

  # Edits after an upload win: the admin's text is what gets previewed and saved.
  defp forget_upload_unless_same(socket, css) do
    if socket.assigns.theme_uploaded_css == css,
      do: socket,
      else: assign(socket, :theme_uploaded_css, nil)
  end

  defp form(css), do: to_form(%{"css" => css}, as: :theme)

  defp css_param(params), do: params |> Map.get("theme", %{}) |> Map.get("css", "")

  defp preview_parse(socket, css) do
    case Import.parse(css) do
      {:ok, result} -> preview(socket, result, [])
      {:error, errors} -> preview(socket, nil, errors)
    end
  end

  defp preview(socket, result, errors) do
    socket
    |> assign(:theme_preview, result)
    |> assign(:theme_errors, errors)
    |> assign(:theme_collision, nil)
  end

  @doc """
  Upload progress for `:theme_file`. A finished file replaces the textarea's
  contents and is previewed, so the preview and the save read the same CSS.
  A rejected file (too large, not .css) never finishes, so its error stays on
  screen and the textarea is left alone.
  """
  def handle_upload_progress(:theme_file, %{done?: true} = entry, socket) do
    css = consume_uploaded_entry(socket, entry, fn %{path: path} -> File.read(path) end)

    # Rendering a non-UTF-8 binary into the textarea would crash the LiveView.
    if String.valid?(css) do
      socket =
        socket
        |> assign(:theme_form, form(css))
        |> assign(:theme_uploaded_css, css)
        |> assign(:theme_upload_rev, socket.assigns.theme_upload_rev + 1)

      {:noreply, preview_parse(socket, css)}
    else
      {:noreply, preview(socket, nil, [gettext("The file is not UTF-8 text.")])}
    end
  end

  def handle_upload_progress(:theme_file, _entry, socket), do: {:noreply, socket}

  defp cancel_uploads(socket) do
    Enum.reduce(socket.assigns.uploads.theme_file.entries, socket, fn entry, socket ->
      cancel_upload(socket, :theme_file, entry.ref)
    end)
  end

  defp store(socket, css, opts) do
    case CustomThemes.import(css, opts) do
      {:ok, theme} ->
        socket
        |> reset_modal()
        |> assign(:show_theme_modal, false)
        |> assign_themes()
        |> put_flash(:info, gettext("Imported %{label}", label: theme.label))

      {:error, :exists, result} ->
        socket
        |> preview(result, [])
        # The upload is consumed by now, so keep the CSS for Replace.
        |> assign(:theme_collision, %ThemeCollision{result: result, css: css})

      {:error, %Ecto.Changeset{} = changeset} ->
        preview(socket, nil, changeset_errors(changeset))

      {:error, errors} when is_list(errors) ->
        preview(socket, nil, errors)
    end
  end

  defp changeset_errors(changeset) do
    for {field, messages} <-
          Ecto.Changeset.traverse_errors(changeset, &MydiaWeb.CoreComponents.translate_error/1),
        message <- messages do
      gettext("%{field}: %{message}", field: field_label(field), message: message)
    end
  end

  defp field_label(:label), do: gettext("Name")
  defp field_label(:slug), do: gettext("Identifier")
  defp field_label(field), do: to_string(field)
end
