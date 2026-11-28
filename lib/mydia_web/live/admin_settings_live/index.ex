defmodule MydiaWeb.AdminSettingsLive.Index do
  use MydiaWeb, :live_view

  alias Mydia.Settings
  alias MydiaWeb.AdminSettingsLive.Components
  alias MydiaWeb.AdminSettingsLive.Labels
  alias MydiaWeb.AdminSettingsLive.LanguageSettings
  alias MydiaWeb.AdminSettingsLive.SmartSpaceSettings
  alias MydiaWeb.AdminSettingsLive.ProxyComponents
  alias MydiaWeb.AdminSettingsLive.ProxySettings
  alias MydiaWeb.AdminSettingsLive.VpnFormComponents
  alias MydiaWeb.AdminSettingsLive.VpnSettings

  alias Mydia.Logger, as: MydiaLogger
  alias MydiaWeb.OperationErrors

  @vpn_events VpnSettings.events()

  @impl true
  def mount(_params, _session, socket) do
    {:ok,
     socket
     |> assign(:page_title, gettext("Configuration - Settings"))
     |> assign(:show_proxy_modal, false)
     |> assign(:proxy_form, nil)
     |> assign(:proxy_test_result, nil)
     |> VpnSettings.mount()
     |> load_data()}
  end

  @impl true
  def handle_params(_params, _url, socket) do
    {:noreply, socket}
  end

  ## General Settings Events

  # A text or number input reports through `phx-blur`, which sends the
  # element's own value alongside its `phx-value-*` metadata — never the
  # `settings` map the clause below expects. Without this clause every
  # typed setting in this screen raised FunctionClauseError on edit, so the
  # database layer was reachable for toggles and selects but not for
  # anything you type, `streaming.max_transcode_height` included.
  @impl true
  def handle_event(
        "update_setting_form",
        %{"key" => key, "category" => category, "value" => value},
        socket
      ) do
    save_setting(socket, key, category, to_string(value))
  end

  @impl true
  def handle_event(
        "update_setting_form",
        %{"category" => category, "settings" => settings},
        socket
      ) do
    category_atom = category_string_to_atom(category)

    results =
      settings
      |> Enum.map(fn {key, value} ->
        changeset =
          validate_config_setting(%{
            key: key,
            value: to_string(value),
            category: category_atom
          })

        if changeset.valid? do
          validated_data = Ecto.Changeset.apply_changes(changeset)

          validated_data_with_user =
            Map.put(validated_data, :updated_by_id, socket.assigns.current_user.id)

          Settings.upsert_config_setting(validated_data_with_user)
        else
          {:error, changeset}
        end
      end)

    if Enum.all?(results, fn result -> match?({:ok, _}, result) end) do
      {:noreply, after_config_write(socket, gettext("Settings updated successfully"))}
    else
      failed_results =
        results
        |> Enum.with_index()
        |> Enum.reject(fn {result, _} -> match?({:ok, _}, result) end)

      Enum.each(failed_results, fn {{:error, error}, idx} ->
        setting_key = Enum.at(Map.keys(settings), idx)

        MydiaLogger.log_error(:liveview, "Failed to update setting",
          error: error,
          error_details: inspect(error, pretty: true),
          operation: :update_setting,
          category: category,
          setting_key: setting_key,
          user_id: socket.assigns.current_user.id
        )
      end)

      error_msg = OperationErrors.user_error_message(:update_setting, :multiple_failures)

      {:noreply,
       socket
       |> put_flash(:error, error_msg)}
    end
  end

  @impl true
  def handle_event(
        "toggle_setting",
        %{"key" => key, "category" => category} = params,
        socket
      ) do
    category_atom = category_string_to_atom(category)

    new_value =
      case {Map.get(params, "next_value"), Map.get(params, "value")} do
        {next_value, _value} when is_binary(next_value) ->
          next_value

        {nil, nil} ->
          case Settings.get_config_setting_by_key(key) do
            nil -> "true"
            setting -> to_string(!Settings.parse_setting_boolean(setting.value))
          end

        {nil, value} ->
          to_string(value)
      end

    changeset =
      validate_config_setting(%{
        key: key,
        value: new_value,
        category: category_atom
      })

    if changeset.valid? do
      validated_data = Ecto.Changeset.apply_changes(changeset)

      validated_data_with_user =
        Map.put(validated_data, :updated_by_id, socket.assigns.current_user.id)

      case Settings.upsert_config_setting(validated_data_with_user) do
        {:ok, _setting} ->
          {:noreply, after_config_write(socket, gettext("Setting updated successfully"))}

        {:error, changeset} ->
          MydiaLogger.log_error(:liveview, "Failed to toggle setting",
            error: changeset,
            error_details: inspect(changeset, pretty: true),
            changeset_errors: changeset.errors,
            operation: :update_setting,
            category: category,
            setting_key: key,
            user_id: socket.assigns.current_user.id
          )

          error_msg = OperationErrors.user_error_message(:update_setting, changeset)

          {:noreply,
           socket
           |> put_flash(:error, error_msg)}
      end
    else
      {:noreply,
       socket
       |> put_flash(:error, gettext("Invalid setting value"))}
    end
  end

  @impl true
  def handle_event("save_language_settings", params, socket) do
    case LanguageSettings.save(params, socket.assigns.current_user.id) do
      {:ok, []} ->
        {:noreply, socket}

      {:ok, _written} ->
        {:noreply, after_config_write(socket, gettext("Setting updated successfully"))}

      {:error, key, :invalid} ->
        {:noreply, put_flash(socket, :error, gettext("Invalid value for %{key}", key: key))}

      {:error, key, reason} ->
        MydiaLogger.log_error(:liveview, "Failed to update language setting",
          error: reason,
          error_details: inspect(reason, pretty: true),
          operation: :update_setting,
          setting_key: key,
          user_id: socket.assigns.current_user.id
        )

        {:noreply,
         put_flash(socket, :error, OperationErrors.user_error_message(:update_setting, reason))}
    end
  end

  @impl true
  def handle_event("save_smart_space_settings", params, socket) do
    {:noreply,
     SmartSpaceSettings.handle_save(params, socket, fn socket ->
       after_config_write(socket, gettext("Setting updated successfully"))
     end)}
  end

  ## Built-in VPN (row + edit modal)

  @impl true
  def handle_event(event, params, socket) when event in @vpn_events do
    socket = VpnSettings.handle_event(event, params, socket)

    # The proxy row reports a VPN target without a VPN, and the target choice
    # is offered only while the VPN is configured.
    {:noreply, assign(socket, :proxy_settings, ProxySettings.current())}
  end

  ## Outbound proxy (row + edit modal + test)

  @impl true
  def handle_event("edit_proxy", _params, socket) do
    settings = ProxySettings.current()
    form = settings |> ProxySettings.form_params() |> ProxySettings.changeset()

    {:noreply,
     socket
     |> assign(:proxy_settings, settings)
     |> assign(:proxy_form, to_form(form, as: :proxy))
     |> assign(:show_proxy_modal, true)}
  end

  @impl true
  def handle_event("validate_proxy", %{"proxy" => params}, socket) do
    changeset = params |> ProxySettings.changeset() |> Map.put(:action, :validate)
    {:noreply, assign(socket, :proxy_form, to_form(changeset, as: :proxy))}
  end

  @impl true
  def handle_event("save_proxy", params, socket) do
    case ProxySettings.save(Map.get(params, "proxy", %{}), socket.assigns.current_user.id) do
      {:ok, []} ->
        {:noreply, assign(socket, :show_proxy_modal, false)}

      {:ok, _written} ->
        # A test still running was started against the previous proxy; its
        # answer would describe a proxy that is no longer configured.
        {:noreply,
         socket
         |> cancel_async(:proxy_test)
         |> assign(:show_proxy_modal, false)
         |> assign(:proxy_test_result, nil)
         |> after_config_write(gettext("Proxy settings saved"))}

      {:error, %Ecto.Changeset{} = changeset} ->
        {:noreply, assign(socket, :proxy_form, to_form(changeset, as: :proxy))}

      {:error, key, reason} ->
        MydiaLogger.log_error(:liveview, "Failed to save proxy settings",
          error: reason,
          operation: :update_setting,
          setting_key: key,
          user_id: socket.assigns.current_user.id
        )

        {:noreply,
         put_flash(socket, :error, OperationErrors.user_error_message(:update_setting, reason))}
    end
  end

  @impl true
  def handle_event("close_proxy_modal", _params, socket) do
    {:noreply, assign(socket, :show_proxy_modal, false)}
  end

  @impl true
  def handle_event("test_proxy", _params, socket) do
    if socket.assigns.proxy_settings.configured? do
      target = ProxySettings.test_target()

      {:noreply,
       socket
       |> assign(:proxy_test_result, :running)
       |> start_async(:proxy_test, fn -> ProxySettings.run_test(target) end)}
    else
      {:noreply, socket}
    end
  end

  @impl true
  def handle_event("clear_crash_queue", _params, socket) do
    Mydia.CrashReporter.clear_queue()

    {:noreply,
     socket
     |> load_data()
     |> put_flash(:info, gettext("Crash report queue cleared"))}
  end

  @impl true
  def handle_event("delete_invalid_config_setting", %{"id" => id}, socket) do
    # Only rows this page reported as unusable can be deleted here: the id is
    # checked against that list rather than trusted, so this cannot be used to
    # delete a working setting.
    socket.assigns.invalid_config_settings
    |> Enum.find(fn %{setting: setting} -> setting.id == id end)
    |> case do
      nil ->
        {:noreply, socket}

      %{setting: setting} ->
        delete_invalid_config_setting(socket, setting)
    end
  end

  @impl true
  def handle_info({:vpn_status, status}, socket) do
    {:noreply,
     socket
     |> VpnSettings.put_status(status)
     |> assign(
       :proxy_settings,
       ProxySettings.put_vpn_status(socket.assigns.proxy_settings, status)
     )}
  end

  @impl true
  def handle_async(:proxy_test, {:ok, result}, socket) do
    {:noreply, assign(socket, :proxy_test_result, result)}
  end

  # Cancelled by a save: the result was already cleared.
  def handle_async(:proxy_test, {:exit, {:shutdown, :cancel}}, socket), do: {:noreply, socket}

  def handle_async(:proxy_test, {:exit, _reason}, socket) do
    {:noreply,
     assign(socket, :proxy_test_result, {:error, gettext("the test stopped unexpectedly")})}
  end

  ## Private Helpers

  # A saved row changes nothing until the cached runtime config is rebuilt:
  # every reader goes through Mydia.Config.get/0, which returns what
  # Loader.reload/0 last stored. When the merged config fails validation the
  # row is still saved, so say it will not apply yet rather than claim success.
  defp after_config_write(socket, success_message) do
    case Mydia.Config.Loader.reload() do
      {:ok, _config} ->
        socket
        |> put_flash(:info, success_message)
        |> load_data()

      {:error, reason} ->
        MydiaLogger.log_error(:liveview, "Failed to reload runtime config after a settings save",
          error: reason,
          error_details: inspect(reason, pretty: true),
          operation: :reload_runtime_config,
          user_id: socket.assigns.current_user.id
        )

        socket
        |> put_flash(
          :error,
          gettext(
            "Setting saved, but the runtime config could not be reloaded because the merged configuration is invalid. The change will take effect once the configuration is valid. Check the logs for the validation error."
          )
        )
        |> load_data()
    end
  end

  # Mydia.Repo only wraps insert/update/insert_or_update (see its module doc),
  # so this delete runs through stock Ecto. A row that is already gone by the
  # time the delete reaches the database (an operator double-clicking Remove,
  # or two admins clearing the same row) does not come back as
  # {:error, changeset}: Ecto.Repo.delete/1 raises Ecto.StaleEntryError for a
  # stale/missing row unless the caller passes :stale_error_field, which this
  # call site does not. Since removing the row is the whole point of this
  # handler, an already-absent row already satisfies the operator's intent,
  # so it is treated the same as a successful delete rather than surfaced as
  # an error.
  defp delete_invalid_config_setting(socket, setting) do
    case Settings.delete_config_setting(setting) do
      {:ok, _} ->
        {:noreply,
         socket |> load_data() |> put_flash(:info, gettext("Removed %{key}", key: setting.key))}

      {:error, changeset} ->
        MydiaLogger.log_error(:liveview, "Failed to delete invalid config setting",
          error: changeset,
          error_details: inspect(changeset, pretty: true),
          operation: :delete_invalid_config_setting,
          setting_key: setting.key
        )

        {:noreply,
         put_flash(socket, :error, gettext("Failed to remove %{key}", key: setting.key))}
    end
  rescue
    Ecto.StaleEntryError ->
      {:noreply,
       socket |> load_data() |> put_flash(:info, gettext("Removed %{key}", key: setting.key))}
  end

  # Validates and persists a single key, then reloads the runtime config.
  # Shared by the typed-input path above; the toggle and select paths predate
  # it and inline the validation, but reload through the same
  # after_config_write/2.
  defp save_setting(socket, key, category, value) do
    changeset =
      validate_config_setting(%{
        key: key,
        value: value,
        category: category_string_to_atom(category)
      })

    cond do
      unchanged?(socket, key, value) ->
        # `phx-blur` fires on every blur, including one that only tabbed
        # through. Writing then would insert a ConfigSetting row holding the
        # value the field was already showing, flipping the provenance badge
        # from Default or YAML to DB and permanently shadowing that key from
        # any later YAML or default change. The layered config is only
        # honest if the database layer holds values an operator actually
        # chose, so an unchanged field writes nothing at all.
        {:noreply, socket}

      changeset.valid? ->
        persist_setting(socket, changeset, key, category)

      true ->
        {:noreply, put_flash(socket, :error, gettext("Invalid setting value"))}
    end
  end

  # Compares against the value the screen is currently showing, which is the
  # *resolved* one across every layer — not just the database row. Comparing
  # against the row alone would still write a first row for a key whose
  # displayed value came from YAML or a schema default, which is the case
  # that matters.
  defp unchanged?(socket, key, value) do
    current =
      socket.assigns
      |> Map.get(:config_settings_with_sources, %{})
      |> Map.values()
      |> List.flatten()
      |> Enum.find(&(&1.key == key))

    case current do
      nil -> false
      setting -> to_string(value) == to_string(setting.value || "")
    end
  end

  defp persist_setting(socket, changeset, key, category) do
    attrs =
      changeset
      |> Ecto.Changeset.apply_changes()
      |> Map.put(:updated_by_id, socket.assigns.current_user.id)

    case Settings.upsert_config_setting(attrs) do
      {:ok, _setting} ->
        {:noreply, after_config_write(socket, gettext("Setting updated successfully"))}

      {:error, error} ->
        MydiaLogger.log_error(:liveview, "Failed to update setting",
          error: error,
          error_details: inspect(error, pretty: true),
          operation: :update_setting,
          category: category,
          setting_key: key,
          user_id: socket.assigns.current_user.id
        )

        {:noreply,
         put_flash(socket, :error, OperationErrors.user_error_message(:update_setting, error))}
    end
  end

  defp load_data(socket) do
    socket
    |> assign(
      :config_settings_with_sources,
      drop_player_settings(get_all_settings_with_sources())
    )
    |> assign(:crash_report_stats, Mydia.CrashReporter.stats())
    |> assign(:invalid_config_settings, Settings.invalid_config_settings())
    |> assign(:hwaccel, Mydia.Streaming.HardwareAccel.capabilities())
    |> assign(:language_settings, LanguageSettings.current())
    |> SmartSpaceSettings.assign_defaults()
    |> assign(:proxy_settings, ProxySettings.current())
    |> assign(:player_enabled?, Mydia.Player.enabled?())
  end

  # The Streaming category, and the hardware-acceleration card the template
  # renders inside it, only apply to player transcodes.
  defp drop_player_settings(settings) do
    if Mydia.Player.enabled?(), do: settings, else: Map.delete(settings, "Streaming")
  end

  defp get_all_settings_with_sources do
    config = Settings.get_runtime_config()
    streaming = config.streaming || %Mydia.Config.Schema.Streaming{}

    all_db_settings = Settings.applied_config_settings_by_key()

    %{
      "Server" => [
        %{
          key: "server.port",
          type: :integer,
          value: config.server.port,
          source: Settings.config_source("PORT", "server.port", all_db_settings)
        },
        %{
          key: "server.host",
          type: :string,
          value: config.server.host,
          source: Settings.config_source("HOST", "server.host", all_db_settings)
        },
        %{
          key: "server.url_scheme",
          type: :string,
          value: config.server.url_scheme,
          source: Settings.config_source("URL_SCHEME", "server.url_scheme", all_db_settings)
        },
        %{
          key: "server.url_host",
          type: :string,
          value: config.server.url_host,
          source: Settings.config_source("URL_HOST", "server.url_host", all_db_settings)
        }
      ],
      # Read-only: Mydia.Repo reads its pool_size and database_path straight
      # from DATABASE_PATH/POOL_SIZE at boot (config/runtime.exs), never from
      # this config layer. Mydia.Config.Schema.Paths deliberately excludes the
      # `database` section, so a row here is rejected on write and would be
      # inert even if it were allowed to save. Shown for visibility only.
      "Database" => [
        %{
          key: "database.path",
          type: :string,
          value: config.database.path,
          editable: false,
          source: Settings.config_source("DATABASE_PATH", "database.path", all_db_settings)
        },
        %{
          key: "database.pool_size",
          type: :integer,
          value: config.database.pool_size,
          editable: false,
          source: Settings.config_source("POOL_SIZE", "database.pool_size", all_db_settings)
        }
      ],
      "Authentication" => [
        %{
          key: "auth.local_enabled",
          type: :boolean,
          value: config.auth.local_enabled,
          source:
            Settings.config_source("LOCAL_AUTH_ENABLED", "auth.local_enabled", all_db_settings)
        },
        %{
          key: "auth.oidc_enabled",
          type: :boolean,
          value: config.auth.oidc_enabled,
          source: Settings.config_source("OIDC_ENABLED", "auth.oidc_enabled", all_db_settings)
        },
        %{
          key: "auth.oidc_link_by_email",
          type: :boolean,
          value: config.auth.oidc_link_by_email,
          source:
            Settings.config_source(
              "OIDC_LINK_BY_EMAIL",
              "auth.oidc_link_by_email",
              all_db_settings
            )
        },
        %{
          key: "auth.oidc_default_role",
          type: :select,
          value: config.auth.oidc_default_role,
          options: Labels.oidc_default_role_options(),
          source:
            Settings.config_source(
              "OIDC_DEFAULT_ROLE",
              "auth.oidc_default_role",
              all_db_settings
            )
        }
      ],
      "Media" => [
        %{
          key: "media.movies_path",
          type: :string,
          value: config.media.movies_path,
          source: Settings.config_source("MOVIES_PATH", "media.movies_path", all_db_settings)
        },
        %{
          key: "media.tv_path",
          type: :string,
          value: config.media.tv_path,
          source: Settings.config_source("TV_PATH", "media.tv_path", all_db_settings)
        },
        %{
          key: "media.minimum_availability",
          type: :select,
          value: config.media.minimum_availability,
          options: MydiaWeb.MinimumAvailabilityLabels.options(),
          source:
            Settings.config_source(
              "MINIMUM_AVAILABILITY",
              "media.minimum_availability",
              all_db_settings
            )
        }
      ],
      "Downloads" => [
        %{
          key: "downloads.monitor_interval_minutes",
          type: :integer,
          value: config.downloads.monitor_interval_minutes,
          source:
            Settings.config_source(
              "DOWNLOAD_MONITOR_INTERVAL_MINUTES",
              "downloads.monitor_interval_minutes",
              all_db_settings
            )
        },
        %{
          key: "downloads.min_seeders",
          type: :integer,
          value: config.downloads.min_seeders,
          placeholder: "0",
          source:
            Settings.config_source(
              "AUTO_SEARCH_MIN_SEEDERS",
              "downloads.min_seeders",
              all_db_settings
            )
        }
      ],
      "Streaming" => [
        %{
          key: "streaming.max_transcode_height",
          type: :integer,
          value: streaming.max_transcode_height,
          source:
            Settings.config_source(
              "MAX_TRANSCODE_HEIGHT",
              "streaming.max_transcode_height",
              all_db_settings
            )
        }
      ],
      "Crash Reporting" => [
        %{
          key: "crash_reporting.enabled",
          type: :boolean,
          value: get_crash_reporting_enabled(all_db_settings),
          # Unlike other settings where env wins, Mydia.CrashReporter.enabled?/0
          # gives the UI/DB setting priority over CRASH_REPORTING_ENABLED, so the
          # toggle must remain interactive even when the env var is set.
          editable: true,
          source: crash_reporting_source(all_db_settings)
        }
      ],
      "Feedback" => [
        %{
          key: "feedback.enabled",
          type: :boolean,
          value: Mydia.Feedback.enabled?(),
          editable: true,
          source: feedback_source(all_db_settings)
        }
      ],
      "Updates" => [
        %{
          key: "update_check.enabled",
          type: :boolean,
          value: Mydia.UpdateCheck.enabled?(),
          source:
            Settings.config_source(
              Mydia.UpdateCheck.env_var(),
              "update_check.enabled",
              all_db_settings
            )
        }
      ],
      "Library" => [
        %{
          key: "library.auto_repair_enabled",
          type: :boolean,
          value: get_library_auto_repair_enabled(all_db_settings),
          source:
            Settings.config_source(
              "DATABASE_AUTO_REPAIR",
              "library.auto_repair_enabled",
              all_db_settings
            )
        },
        %{
          key: "library.auto_repair_threshold",
          type: :integer,
          value: get_library_auto_repair_threshold(all_db_settings),
          source:
            Settings.config_source(
              "DATABASE_AUTO_REPAIR_THRESHOLD",
              "library.auto_repair_threshold",
              all_db_settings
            )
        }
      ]
    }
  end

  # Deliberately NOT Settings.config_source/3: crash reporting is a privacy
  # toggle that inverts the global env > DB precedence. Mydia.CrashReporter.enabled?/0
  # gives the UI/DB setting priority over CRASH_REPORTING_ENABLED so the operator's
  # explicit opt-out always wins, so the source badge must report :database (not
  # :env) whenever a DB row exists. Keep this in sync with CrashReporter.enabled?/0.
  defp crash_reporting_source(all_db_settings) do
    cond do
      Map.has_key?(all_db_settings, "crash_reporting.enabled") -> :database
      System.get_env("CRASH_REPORTING_ENABLED") != nil -> :env
      true -> :default
    end
  end

  defp get_crash_reporting_enabled(all_db_settings) do
    case Map.get(all_db_settings, "crash_reporting.enabled") do
      nil ->
        case System.get_env("CRASH_REPORTING_ENABLED") do
          nil -> false
          value -> Settings.parse_setting_boolean(value)
        end

      setting ->
        Settings.parse_setting_boolean(setting.value)
    end
  end

  defp feedback_source(all_db_settings) do
    if Map.has_key?(all_db_settings, "feedback.enabled") do
      :database
    else
      :default
    end
  end

  defp get_library_auto_repair_enabled(all_db_settings) do
    case System.get_env("DATABASE_AUTO_REPAIR") do
      nil ->
        case Map.get(all_db_settings, "library.auto_repair_enabled") do
          nil ->
            Application.get_env(:mydia, :database_auto_repair, true)

          setting ->
            Settings.parse_setting_boolean(setting.value)
        end

      value ->
        Settings.parse_setting_boolean(value)
    end
  end

  defp get_library_auto_repair_threshold(all_db_settings) do
    case System.get_env("DATABASE_AUTO_REPAIR_THRESHOLD") do
      nil ->
        case Map.get(all_db_settings, "library.auto_repair_threshold") do
          nil ->
            Application.get_env(:mydia, :database_auto_repair_threshold, 10)

          setting ->
            case Integer.parse(setting.value) do
              {int, ""} -> int
              _ -> 10
            end
        end

      value ->
        case Integer.parse(value) do
          {int, ""} -> int
          _ -> 10
        end
    end
  end

  defp validate_config_setting(attrs) do
    types = %{
      key: :string,
      value: :string,
      category: :string
    }

    attrs_with_string_category =
      case Map.get(attrs, :category) do
        nil -> attrs
        category when is_atom(category) -> Map.put(attrs, :category, to_string(category))
        _category -> attrs
      end

    {%{}, types}
    |> Ecto.Changeset.cast(attrs_with_string_category, Map.keys(types))
    |> Ecto.Changeset.validate_required([:key, :category])
  end

  defp category_string_to_atom(category_string) do
    case category_string do
      "Server" -> :server
      "Database" -> :general
      "Authentication" -> :auth
      "Media" -> :media
      "Downloads" -> :downloads
      "Streaming" -> :streaming
      "Crash Reporting" -> :crash_reporting
      "Feedback" -> :feedback
      "Notifications" -> :notifications
      "Library" -> :library
      _ -> :general
    end
  end
end
