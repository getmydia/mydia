defmodule MydiaWeb.AdminSettingsLive.VpnSettings do
  @moduledoc """
  Assigns and events for the built-in VPN row of Admin Settings and its edit
  modal, split out of `MydiaWeb.AdminSettingsLive.Index` to keep that file
  readable. Validation and saving live in `Mydia.Vpn.Settings`; this module only
  moves params and results between it and the socket.

  Secret values never land in an assign: the form keeps a typed secret in the
  browser, and only the submit carries it to `Settings.save/2`.
  """
  use Gettext, backend: MydiaWeb.Gettext

  import Phoenix.Component, only: [assign: 3, to_form: 2]
  import Phoenix.LiveView, only: [connected?: 1, put_flash: 3]

  alias Mydia.Vpn.Config, as: VpnConfig
  alias Mydia.Vpn.Preflight
  alias Mydia.Vpn.Settings
  alias Mydia.Vpn.Status, as: VpnStatus

  @events ~w(open_vpn_settings close_vpn_settings validate_vpn save_vpn replace_vpn_secret)

  @secret_fields Settings.secret_fields()
  @secret_keys Enum.map(@secret_fields, &Atom.to_string/1)
  # Values a segmented control sends as a click rather than a form change.
  @choice_keys Enum.map(Settings.fields() -- @secret_fields, &Atom.to_string/1)

  @doc "The events `handle_event/3` answers."
  def events, do: @events

  @doc "Subscribes to status broadcasts and fills the row's assigns."
  def mount(socket) do
    if connected?(socket), do: Phoenix.PubSub.subscribe(Mydia.PubSub, VpnStatus.topic())

    socket
    |> assign(:show_vpn_modal, false)
    |> refresh()
  end

  @doc "Re-reads whether the VPN is configured and its status."
  def refresh(socket, status \\ :fetch) do
    config = Mydia.Vpn.config()
    on? = match?(%VpnConfig{enabled?: true}, config)
    status = if status == :fetch, do: Mydia.Vpn.status(), else: status

    socket
    |> assign(:vpn_on?, on?)
    |> assign(:vpn_status, if(on?, do: status))
    |> assign(:vpn_warnings, (config && config.warnings) || [])
  end

  @doc "Applies a status broadcast."
  def put_status(socket, status), do: refresh(socket, status)

  def handle_event("open_vpn_settings", _params, socket) do
    vpn_config = Mydia.Vpn.config() || %VpnConfig{}

    socket
    |> assign(:show_vpn_modal, true)
    |> assign(:vpn_params, %{})
    |> assign(:vpn_sources, Settings.sources(&System.get_env/1))
    |> assign(:vpn_saved_secrets, Map.new(@secret_fields, &{&1, Settings.secret_saved?(&1)}))
    |> assign(:vpn_replacing, [])
    |> assign(:vpn_typed_secrets, [])
    |> assign(:vpn_confirm, nil)
    |> assign(:vpn_preflight, Preflight.read(vpn_config.gluetun_dir))
    |> assign(:vpn_env_names, vpn_config.env_vpn_names)
    |> assign_form(%{})
  end

  def handle_event("close_vpn_settings", _params, socket) do
    socket
    |> assign(:show_vpn_modal, false)
    |> assign(:vpn_confirm, nil)
  end

  # A form change carries every rendered input, typed secrets included.
  def handle_event("validate_vpn", %{"vpn" => params}, socket) do
    params = Map.merge(socket.assigns.vpn_params, params)

    socket
    |> assign(:vpn_typed_secrets, typed_secrets(params))
    |> assign(:vpn_confirm, nil)
    |> assign_form(params)
  end

  # A segmented control click carries only its own value.
  def handle_event("validate_vpn", params, socket) do
    params = Map.merge(socket.assigns.vpn_params, Map.take(params, @choice_keys))

    socket
    |> assign(:vpn_confirm, nil)
    |> assign_form(params)
  end

  def handle_event("save_vpn", %{"vpn" => params}, socket) do
    params = Map.merge(socket.assigns.vpn_params, params)
    confirm = Settings.disruptive_change(params)

    if confirm != nil and confirm != socket.assigns.vpn_confirm do
      assign(socket, :vpn_confirm, confirm)
    else
      save(socket, params)
    end
  end

  def handle_event("replace_vpn_secret", %{"field" => field}, socket) do
    case Enum.find(@secret_fields, &(Atom.to_string(&1) == field)) do
      nil -> socket
      field -> assign(socket, :vpn_replacing, [field | socket.assigns.vpn_replacing])
    end
  end

  defp save(socket, params) do
    case Settings.save(params, updated_by_id: socket.assigns.current_user.id) do
      :ok ->
        socket
        |> assign(:show_vpn_modal, false)
        |> assign(:vpn_confirm, nil)
        |> put_flash(:info, gettext("VPN settings saved. Applying them now."))
        |> refresh()

      {:error, changeset} ->
        socket
        |> assign(:vpn_confirm, nil)
        |> assign(:vpn_typed_secrets, typed_secrets(params))
        |> assign(:vpn_params, Map.drop(params, @secret_keys))
        |> assign(:vpn_form, to_form(changeset, as: :vpn))
    end
  end

  # The form keeps the merged params without secrets, so a later click on a
  # segmented control can re-validate everything else.
  defp assign_form(socket, params) do
    changeset = Settings.form_changeset(params, Mydia.Settings.get_runtime_config().vpn)

    socket
    |> assign(:vpn_params, Map.drop(params, @secret_keys))
    |> assign(:vpn_form, to_form(changeset, as: :vpn))
  end

  defp typed_secrets(params) do
    Enum.filter(@secret_fields, fn field ->
      value = params[Atom.to_string(field)]
      is_binary(value) and String.trim(value) != ""
    end)
  end
end
