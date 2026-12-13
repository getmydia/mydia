defmodule MydiaWeb.ProfileLive.Index do
  use MydiaWeb, :live_view

  import MydiaWeb.ProfileLive.Components

  alias Mydia.Accounts
  alias Mydia.Accounts.Avatar
  alias Mydia.Accounts.Themes
  alias Mydia.Accounts.UserPreference
  alias Mydia.Settings
  alias Mydia.Settings.LibraryPath
  alias MydiaWeb.Formatters

  @add_pref_keys ~w(
    add_movie_library_path_id
    add_series_library_path_id
    add_quality_profile_id
    add_season_monitoring
    add_monitored
    add_search_on_add
  )

  @impl true
  def mount(_params, _session, socket) do
    user = socket.assigns.current_user
    preference = Accounts.get_user_preference!(user)
    libraries = Settings.list_library_paths()

    socket =
      socket
      |> allow_upload(:avatar,
        accept: ~w(.jpg .jpeg .png .webp .gif),
        max_entries: 1,
        max_file_size: 5_000_000
      )
      |> assign(:has_password, Accounts.password_user?(user))
      |> assign(:oidc_configured, Accounts.oidc_configured?())
      |> assign(:oidc_linked, Accounts.oidc_user?(user))
      |> assign(:oidc_unlink_blocker, Accounts.oidc_unlink_blocker(user))
      |> assign(:auth_method, Accounts.auth_method(user))
      |> assign(:local_auth_enabled, Mydia.Config.get().auth.local_enabled)
      |> assign(:page_url, nil)
      |> assign(:profile_form, to_form(Accounts.change_profile(user)))
      |> assign(:password_form, to_form(password_changeset(), as: :password))
      |> assign(:show_password_modal, false)
      |> assign(:password_error, nil)
      # Preferences
      |> assign(:preference, preference)
      |> assign(:language_options, language_options())
      |> assign(:themes, themes())
      |> assign(:light_themes, Themes.light())
      |> assign(:dark_themes, Themes.dark())
      # Add defaults
      |> assign(
        :movie_library_options,
        library_options(libraries, LibraryPath.movie_library_types())
      )
      |> assign(
        :series_library_options,
        library_options(libraries, LibraryPath.series_library_types())
      )
      |> assign(
        :quality_profile_options,
        Enum.map(Settings.list_quality_profiles(), &{&1.id, &1.name})
      )
      |> assign(:add_prefs, preference.preferences)
      |> assign(:time_zone_options, time_zone_options())
      |> assign(:server_time_zone, Mydia.TimeDisplay.instance_time_zone())

    {:ok, socket}
  end

  @impl true
  def handle_params(_params, url, socket) do
    {:noreply,
     socket
     |> assign(:page_title, gettext("Profile & Preferences"))
     |> assign(:page_url, url)}
  end

  ## Profile Events

  @impl true
  def handle_event("validate_profile", %{"user" => params}, socket) do
    user = socket.assigns.current_user

    params =
      if params["avatar_url"] in ["", nil] and is_binary(user.avatar_url) and
           String.starts_with?(user.avatar_url, "/generated/avatars/") do
        Map.put(params, "avatar_url", user.avatar_url)
      else
        params
      end

    changeset =
      user
      |> Accounts.change_profile(params)
      |> Map.put(:action, :validate)

    {:noreply, assign(socket, :profile_form, to_form(changeset))}
  end

  @impl true
  def handle_event("cancel_avatar_upload", %{"ref" => ref}, socket) do
    {:noreply, cancel_upload(socket, :avatar, ref)}
  end

  @impl true
  def handle_event("remove_avatar", _params, socket) do
    user = socket.assigns.current_user

    case Accounts.update_profile(user, %{"avatar_url" => nil}) do
      {:ok, updated_user} ->
        Accounts.delete_avatar_file(user)

        {:noreply,
         socket
         |> assign(:current_user, updated_user)
         |> assign(:profile_form, to_form(Accounts.change_profile(updated_user)))
         |> put_flash(:info, gettext("Avatar removed"))}

      {:error, changeset} ->
        {:noreply, assign(socket, :profile_form, to_form(changeset))}
    end
  end

  @impl true
  def handle_event("save_profile", %{"user" => params}, socket) do
    user = socket.assigns.current_user

    params =
      if params["avatar_url"] in ["", nil] and is_binary(user.avatar_url) and
           String.starts_with?(user.avatar_url, "/generated/avatars/") do
        Map.put(params, "avatar_url", user.avatar_url)
      else
        params
      end

    validation_changeset =
      user
      |> Accounts.change_profile(params)
      |> Map.put(:action, :validate)

    if validation_changeset.valid? do
      uploaded_avatar_url =
        consume_uploaded_entries(socket, :avatar, fn %{path: path}, entry ->
          case Avatar.store_avatar(user, path, entry.client_name) do
            {:ok, url_path} -> {:ok, url_path}
            {:error, reason} -> {:error, reason}
          end
        end)
        |> List.first()

      params =
        if uploaded_avatar_url do
          Map.put(params, "avatar_url", uploaded_avatar_url)
        else
          params
        end

      case Accounts.update_profile(user, params) do
        {:ok, updated_user} ->
          if is_binary(user.avatar_url) and
               String.starts_with?(user.avatar_url, "/generated/avatars/") and
               updated_user.avatar_url != user.avatar_url do
            Accounts.delete_avatar_file(user)
          end

          {:noreply,
           socket
           |> assign(:current_user, updated_user)
           |> assign(:profile_form, to_form(Accounts.change_profile(updated_user)))
           |> put_flash(:info, gettext("Profile updated successfully"))}

        {:error, changeset} ->
          {:noreply, assign(socket, :profile_form, to_form(changeset))}
      end
    else
      {:noreply, assign(socket, :profile_form, to_form(validation_changeset))}
    end
  end

  @impl true
  def handle_event("show_password_modal", _params, socket) do
    {:noreply,
     socket
     |> assign(:show_password_modal, true)
     |> assign(:password_form, to_form(password_changeset(), as: :password))
     |> assign(:password_error, nil)}
  end

  @impl true
  def handle_event("hide_password_modal", _params, socket) do
    {:noreply, assign(socket, :show_password_modal, false)}
  end

  @impl true
  def handle_event("validate_password", %{"password" => params}, socket) do
    changeset =
      password_changeset(params)
      |> Map.put(:action, :validate)

    {:noreply, assign(socket, :password_form, to_form(changeset, as: :password))}
  end

  @impl true
  def handle_event("change_password", %{"password" => params}, socket) do
    current_password = params["current_password"] || ""
    new_password = params["new_password"] || ""
    confirm_password = params["confirm_password"] || ""

    case Accounts.change_password(
           socket.assigns.current_user,
           current_password,
           new_password,
           confirm_password
         ) do
      {:ok, _user} ->
        {:noreply,
         socket
         |> assign(:show_password_modal, false)
         |> assign(:password_form, to_form(password_changeset(), as: :password))
         |> assign(:password_error, nil)
         |> put_flash(:info, gettext("Password changed successfully"))}

      {:error, :invalid_password} ->
        {:noreply, assign(socket, :password_error, gettext("Current password is incorrect"))}

      {:error, changeset} ->
        {:noreply, assign(socket, :password_form, to_form(changeset, as: :password))}
    end
  end

  ## Preferences Events

  @impl true
  def handle_event("update_add_defaults", params, socket) do
    changes =
      @add_pref_keys
      |> Enum.filter(&Map.has_key?(params, &1))
      |> Map.new(fn key -> {key, normalize_add_pref(key, params[key])} end)

    case Accounts.update_preference(socket.assigns.preference, %{"preferences" => changes}) do
      {:ok, preference} ->
        {:noreply,
         socket
         |> assign(:preference, preference)
         |> assign(:add_prefs, preference.preferences)}

      {:error, changeset} ->
        {:noreply, put_flash(socket, :error, Formatters.format_changeset_errors(changeset))}
    end
  end

  @impl true
  def handle_event("toggle_hide_player", _params, socket) do
    if socket.assigns.player_enabled do
      # @hide_player also folds in the server switch, so the flip must read
      # the stored preference rather than the folded assign.
      hidden = !UserPreference.hide_player?(socket.assigns.preference)

      case Accounts.update_preference(socket.assigns.preference, %{"hide_player" => hidden}) do
        {:ok, preference} ->
          {:noreply,
           socket
           |> assign(:preference, preference)
           |> assign(:hide_player, hidden)}

        {:error, _changeset} ->
          {:noreply, put_flash(socket, :error, gettext("Failed to update the player setting"))}
      end
    else
      {:noreply, socket}
    end
  end

  def handle_event("set_time_zone", %{"time_zone" => zone}, socket) do
    save_time_display(socket, %{"time_zone" => if(zone == "", do: nil, else: zone)})
  end

  def handle_event("set_clock_format", %{"clock" => clock}, socket) do
    save_time_display(socket, %{"clock_format" => clock})
  end

  def handle_event("set_week_start", %{"week_start" => week_start}, socket) do
    save_time_display(socket, %{"week_start" => week_start})
  end

  # A full reload, not a re-render: the root layout (<html lang>, sidebar) is
  # outside this LiveView and only re-renders on an HTTP request.
  def handle_event("set_interface_language", %{"interface_language" => code}, socket) do
    case Accounts.update_preference(socket.assigns.preference, %{"interface_language" => code}) do
      {:ok, _preference} ->
        {:noreply, redirect(socket, to: ~p"/profile")}

      {:error, _changeset} ->
        {:noreply, put_flash(socket, :error, gettext("Could not save your language"))}
    end
  end

  ## Private Helpers

  defp themes do
    [
      {gettext("System"), "system", "hero-computer-desktop"},
      {gettext("Light"), "light", "hero-sun"},
      {gettext("Dark"), "dark", "hero-moon"}
    ]
  end

  defp language_options do
    auto = {gettext("Automatic (browser language)"), "auto"}

    [auto | Enum.map(Mydia.Locale.available(), &{language_label(&1), &1.code})]
  end

  defp language_label(%Mydia.Locale.Info{code: "en", native_name: name}), do: name

  defp language_label(%Mydia.Locale.Info{native_name: name, completion: c}),
    do: "#{name} · #{round(c * 100)}%"

  defp save_time_display(socket, delta) do
    case Accounts.update_preference(socket.assigns.preference, delta) do
      {:ok, preference} ->
        {:noreply,
         socket
         |> assign(:preference, preference)
         |> assign(:time_display, Mydia.TimeDisplay.for_user(preference, socket.assigns.locale))}

      {:error, _changeset} ->
        {:noreply,
         put_flash(socket, :error, gettext("Could not save your date and time settings"))}
    end
  end

  defp clock_label(%Mydia.TimeDisplay{clock: :h12}), do: gettext("12-hour")
  defp clock_label(%Mydia.TimeDisplay{clock: :h24}), do: gettext("24-hour")

  # IANA zones grouped by region ("Europe", "America", ...) for <optgroup>s.
  # Zones without a region prefix, and Etc/*, go under "Other".
  defp time_zone_options do
    Tzdata.canonical_zone_list()
    |> Enum.group_by(fn zone ->
      case String.split(zone, "/", parts: 2) do
        [region, _] when region != "Etc" -> region
        _ -> "Other"
      end
    end)
    |> Enum.sort_by(fn {region, _} -> {region == "Other", region} end)
    |> Enum.map(fn {region, zones} ->
      {region, Enum.map(Enum.sort(zones), &{String.replace(&1, "_", " "), &1})}
    end)
  end

  defp library_options(libraries, types) do
    matching = Enum.filter(libraries, &(&1.type in types))
    labels = LibraryPath.display_names(matching)

    Enum.map(matching, &{&1.id, Map.fetch!(labels, &1.id)})
  end

  # An empty select means "inherit", stored as nil rather than "".
  defp normalize_add_pref(_key, ""), do: nil
  defp normalize_add_pref(key, "true") when key in ~w(add_monitored add_search_on_add), do: true
  defp normalize_add_pref(key, "false") when key in ~w(add_monitored add_search_on_add), do: false
  defp normalize_add_pref(_key, value), do: value

  defp password_changeset(params \\ %{}) do
    types = %{
      current_password: :string,
      new_password: :string,
      confirm_password: :string
    }

    {%{}, types}
    |> Ecto.Changeset.cast(params, Map.keys(types))
    |> Ecto.Changeset.validate_required([:current_password, :new_password, :confirm_password])
    |> Ecto.Changeset.validate_length(:new_password,
      min: 8,
      message: gettext("must be at least 8 characters")
    )
    |> validate_password_confirmation()
  end

  defp validate_password_confirmation(changeset) do
    new_password = Ecto.Changeset.get_change(changeset, :new_password)
    confirm_password = Ecto.Changeset.get_change(changeset, :confirm_password)

    if new_password && confirm_password && new_password != confirm_password do
      Ecto.Changeset.add_error(
        changeset,
        :confirm_password,
        gettext("does not match new password")
      )
    else
      changeset
    end
  end

  defp auth_type(:local_and_oidc), do: gettext("Local + SSO")
  defp auth_type(:oidc), do: gettext("OpenID Connect (SSO)")
  defp auth_type(:local), do: gettext("Local")

  defp format_datetime(nil, _display), do: gettext("Never")

  defp format_datetime(datetime, display) do
    format(datetime, :datetime, display)
  end

  defp upload_error_to_string(:too_large), do: gettext("Image is too large (maximum 5MB)")

  defp upload_error_to_string(:too_many_files),
    do: gettext("Only one image can be uploaded at a time")

  defp upload_error_to_string(:not_accepted),
    do: gettext("Unacceptable file type. Please upload a JPG, PNG, WebP, or GIF.")

  defp upload_error_to_string(other), do: gettext("Upload error: %{error}", error: inspect(other))

  defp external_avatar_url(value) when is_binary(value) do
    if String.starts_with?(value, "/generated/avatars/") do
      ""
    else
      value
    end
  end

  defp external_avatar_url(_), do: ""
end
