defmodule MydiaWeb.AdminSettingsLive.ProxyEvents do
  @moduledoc """
  The socket side of the Proxy row of Admin Settings: its edit modal and the
  connection test. Split out of `MydiaWeb.AdminSettingsLive.Index` to keep that
  file readable; reading and writing the settings is `ProxySettings`.
  """
  use Gettext, backend: MydiaWeb.Gettext

  import Phoenix.Component, only: [assign: 3, to_form: 2]
  import Phoenix.LiveView, only: [cancel_async: 2, put_flash: 3, start_async: 3]

  alias Mydia.Logger, as: MydiaLogger
  alias MydiaWeb.AdminSettingsLive.ProxySettings
  alias MydiaWeb.OperationErrors

  @events ~w(edit_proxy validate_proxy save_proxy close_proxy_modal test_proxy)

  @doc "The events `handle_event/3` answers."
  def events, do: @events

  @doc """
  Handles a proxy event and returns the socket. `after_write` is called with
  the socket and a flash message once a save wrote something.
  """
  def handle_event("edit_proxy", _params, socket, _after_write) do
    settings = ProxySettings.current()
    form = settings |> ProxySettings.form_params() |> ProxySettings.changeset()

    socket
    |> assign(:proxy_settings, settings)
    |> assign(:proxy_form, to_form(form, as: :proxy))
    |> assign(:show_proxy_modal, true)
  end

  def handle_event("validate_proxy", %{"proxy" => params}, socket, _after_write) do
    changeset = params |> ProxySettings.changeset() |> Map.put(:action, :validate)
    assign(socket, :proxy_form, to_form(changeset, as: :proxy))
  end

  def handle_event("save_proxy", params, socket, after_write) do
    case ProxySettings.save(Map.get(params, "proxy", %{}), socket.assigns.current_user.id) do
      {:ok, []} ->
        assign(socket, :show_proxy_modal, false)

      {:ok, _written} ->
        # A test still running was started against the previous proxy; its
        # answer would describe a proxy that is no longer configured.
        socket
        |> cancel_async(:proxy_test)
        |> assign(:show_proxy_modal, false)
        |> assign(:proxy_test_result, nil)
        |> after_write.(gettext("Proxy settings saved"))

      {:error, %Ecto.Changeset{} = changeset} ->
        assign(socket, :proxy_form, to_form(changeset, as: :proxy))

      {:error, key, reason} ->
        MydiaLogger.log_error(:liveview, "Failed to save proxy settings",
          error: reason,
          operation: :update_setting,
          setting_key: key,
          user_id: socket.assigns.current_user.id
        )

        put_flash(socket, :error, OperationErrors.user_error_message(:update_setting, reason))
    end
  end

  def handle_event("close_proxy_modal", _params, socket, _after_write) do
    assign(socket, :show_proxy_modal, false)
  end

  def handle_event("test_proxy", _params, socket, _after_write) do
    if socket.assigns.proxy_settings.configured? do
      target = ProxySettings.test_target()

      socket
      |> assign(:proxy_test_result, :running)
      |> start_async(:proxy_test, fn -> ProxySettings.run_test(target) end)
    else
      socket
    end
  end

  @doc "Stores the result of the `:proxy_test` async task."
  def handle_async({:ok, result}, socket), do: assign(socket, :proxy_test_result, result)

  # Cancelled by a save: the result was already cleared.
  def handle_async({:exit, {:shutdown, :cancel}}, socket), do: socket

  def handle_async({:exit, _reason}, socket) do
    assign(socket, :proxy_test_result, {:error, gettext("the test stopped unexpectedly")})
  end
end
