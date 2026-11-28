defmodule MydiaWeb.AdminSettingsLive.VpnComponents do
  @moduledoc """
  The built-in VPN row of Admin Settings and its edit modal. Values and writes
  live in `Mydia.Vpn.Settings`; events are handled by
  `MydiaWeb.AdminSettingsLive.VpnSettings`.

  The field rows, with their source badges, are the ones the built-in client's
  modal uses (`MydiaWeb.AdminDownloadClientsLive.BuiltInFieldComponents`), with
  the `vpn` namespace. Secret inputs are never bound to a value.
  """
  use MydiaWeb, :html

  import MydiaWeb.AdminDownloadClientsLive.BuiltInFieldComponents

  alias Mydia.Vpn.Preflight
  alias Mydia.Vpn.Providers
  alias Mydia.Vpn.Status, as: VpnStatus

  @ns "vpn"

  ## Row

  attr :on?, :boolean, required: true, doc: "the VPN is configured and enabled"
  # nil when no VPN runs or its status could not be read.
  attr :status, VpnStatus, default: nil

  def vpn_section(assigns) do
    ~H"""
    <.admin_section id="vpn-settings" title={gettext("Built-in VPN")} icon="hero-shield-check">
      <.admin_list id="vpn-list" items={[:vpn]}>
        <:row :let={_}>
          <.admin_row id="vpn-settings-row">
            <:title>
              {gettext("Built-in VPN")}
              <span id="vpn-experimental" class="badge badge-sm badge-warning badge-soft">
                {gettext("Experimental")}
              </span>
            </:title>
            <:descriptor>
              <span id="vpn-state-value">{state_text(@on?, @status)}</span>
            </:descriptor>
            <:details :if={@on? and @status != nil}>
              <span id="vpn-leak-torrent" class="block">
                {gettext("Torrent traffic: %{state}", state: leak_text(@status.leak.torrent))}
              </span>
              <span id="vpn-leak-proxy" class="block">
                {gettext("Proxy: %{state}", state: leak_text(@status.leak.proxy))}
              </span>
            </:details>
            <:actions>
              <.row_actions>
                <.row_action
                  id="vpn-edit"
                  icon="hero-pencil"
                  title={gettext("Edit")}
                  phx-click="open_vpn_settings"
                />
              </.row_actions>
            </:actions>
          </.admin_row>
        </:row>
        <:empty>{gettext("VPN settings are unavailable.")}</:empty>
      </.admin_list>
    </.admin_section>
    """
  end

  defp state_text(false, _status), do: gettext("Not configured")
  defp state_text(true, status), do: status |> vpn_tile() |> tile_text()

  defp tile_text({value, nil}), do: value
  defp tile_text({value, desc}), do: "#{value}: #{desc}"

  defp leak_text(:ok), do: gettext("verified")
  defp leak_text(:skipped), do: gettext("not tunneled")
  defp leak_text(:pending), do: gettext("being checked")
  defp leak_text({:error, reason}), do: gettext("failed. %{why}", why: VpnStatus.describe(reason))

  ## Status tiles, shared with the built-in client's panel

  @doc "The status as `{value, description or nil}`."
  def vpn_tile(nil), do: {gettext("Unknown"), nil}

  # Up with a failed leak check side reads as down, with that side's reason.
  def vpn_tile(%VpnStatus{vpn: {:up, _} = up} = status) do
    case VpnStatus.blocking_reason(status) do
      nil -> vpn_tile(up)
      reason -> {gettext("Down"), VpnStatus.describe(reason)}
    end
  end

  def vpn_tile(%VpnStatus{vpn: vpn}), do: vpn_tile(vpn)
  def vpn_tile(:off), do: {gettext("Off"), nil}
  def vpn_tile(:connecting), do: {gettext("Connecting"), nil}

  def vpn_tile({:up, %{provider: provider, public_ip: ip}}),
    do:
      {gettext("Connected"),
       gettext("via %{provider}, public IP %{ip}",
         provider: provider_label(provider),
         ip: ip || "?"
       )}

  def vpn_tile({:down, reason}), do: {gettext("Down"), VpnStatus.describe(reason)}

  @doc "The status as a tone: `:success`, `:warning`, `:error` or `:neutral`."
  def vpn_tone(nil), do: :warning

  def vpn_tone(%VpnStatus{vpn: {:up, _}} = status),
    do: if(VpnStatus.blocking_reason(status), do: :error, else: :success)

  def vpn_tone(%VpnStatus{vpn: vpn}), do: vpn_tone(vpn)
  def vpn_tone({:up, _}), do: :success
  def vpn_tone(:connecting), do: :warning
  def vpn_tone(:off), do: :neutral
  def vpn_tone({:down, _}), do: :error

  defp provider_label(name) do
    case Providers.get(name) do
      %{label: label} -> label
      nil -> name || "?"
    end
  end

  ## Modal

  attr :form, Phoenix.HTML.Form, required: true
  attr :sources, :map, required: true, doc: "Settings.sources/1; a missing field reads :default"
  attr :saved_secrets, :map, required: true, doc: "%{field => Settings.secret_saved?/1}"
  attr :replacing, :list, required: true, doc: "saved secret fields the user chose to replace"
  attr :typed_secrets, :list, required: true, doc: "secret fields with a typed value"
  attr :confirm, :any, required: true, doc: "nil or :vpn_off"
  attr :preflight, :any, required: true, doc: "Preflight.read/1"
  attr :env_vpn_names, :list, required: true

  def vpn_modal(assigns) do
    provider = Providers.get(assigns.form[:provider].value)
    preflight = preflight_map(assigns.preflight)

    assigns =
      assigns
      |> assign(:provider, provider)
      |> assign(:vpn_type, effective_type(provider, assigns.form[:type].value))
      |> assign(:preflight_map, preflight)
      |> assign(:blocked?, preflight != nil and Preflight.blocking_reason(preflight) != nil)
      # Missing capabilities only stop the VPN being turned on; it can always be turned off.
      |> assign(
        :vpn_on?,
        Phoenix.HTML.Form.normalize_value("checkbox", assigns.form[:enabled].value)
      )

    ~H"""
    <.admin_modal
      id="vpn-modal"
      icon="hero-shield-check"
      title={gettext("Built-in VPN")}
      subtitle={gettext("Provider and sign-in for the VPN Mydia can route traffic through")}
      on_close="close_vpn_settings"
    >
      <.form
        for={@form}
        id="vpn-settings-form"
        phx-change="validate_vpn"
        phx-submit="save_vpn"
        class="space-y-4"
      >
        <div :for={msg <- base_errors(@form)} role="alert" class="alert alert-error alert-soft">
          <.icon name="hero-exclamation-circle" class="size-5 shrink-0" />
          <span class="text-sm">{msg}</span>
        </div>

        <.vpn_setup_card
          :if={@preflight_map && Enum.any?(@preflight_map, fn {_k, v} -> v == :missing end)}
          preflight={@preflight_map}
        />

        <.field_row
          field={:enabled}
          label={gettext("Use the VPN")}
          sources={@sources}
          ns={ns()}
        >
          <.input
            field={@form[:enabled]}
            id="vpn-field-enabled"
            type="checkbox"
            container_class=""
            class="toggle toggle-primary"
            label={gettext("Run the built-in VPN")}
            disabled={locked?(@sources, :enabled) or (@blocked? and not @vpn_on?)}
          />
          <:hint>
            {gettext(
              "Torrents and the outbound proxy can then go through it. Choose what uses it in the built-in client's settings and the outbound proxy row."
            )}
          </:hint>
        </.field_row>

        <.field_row field={:provider} label={gettext("Provider")} sources={@sources} ns={ns()}>
          <.input
            field={@form[:provider]}
            id="vpn-field-provider"
            type="select"
            container_class=""
            prompt={gettext("Choose a provider")}
            options={Enum.map(Providers.all(), &{&1.label, &1.name})}
            value={if(@provider, do: @provider.name, else: @form[:provider].value)}
            disabled={locked?(@sources, :provider)}
          />
        </.field_row>

        <%= if @provider do %>
          <.field_row
            :if={length(@provider.types) > 1}
            field={:type}
            label={gettext("VPN type")}
            sources={@sources}
            ns={ns()}
          >
            <%= if locked?(@sources, :type) do %>
              <p class="text-sm">{type_label(@vpn_type)}</p>
            <% else %>
              <.segmented_control
                id="vpn-type"
                value={@vpn_type}
                event="validate_vpn"
                param="type"
                label={gettext("VPN type")}
              >
                <:option
                  :for={type <- @provider.types}
                  id={"vpn-type-#{type}"}
                  value={type}
                  label={type_label(type)}
                />
              </.segmented_control>
            <% end %>
          </.field_row>
          <input
            :if={!locked?(@sources, :type)}
            type="hidden"
            name={@form[:type].name}
            value={@vpn_type}
          />

          <.credential_fields
            form={@form}
            sources={@sources}
            vpn_type={@vpn_type}
            saved_secrets={@saved_secrets}
            replacing={@replacing}
            typed_secrets={@typed_secrets}
          />

          <.extra_env_note provider={@provider} vpn_type={@vpn_type} />
        <% else %>
          <p class="text-sm text-base-content/60">
            {gettext("Choose a provider to see its sign-in fields.")}
          </p>
        <% end %>

        <fieldset
          id="vpn-server-location"
          class="fieldset bg-base-200 border border-base-300 rounded-box p-4"
        >
          <legend class="fieldset-legend">{gettext("Server location")}</legend>
          <div class="grid grid-cols-1 sm:grid-cols-2 gap-x-4">
            <.text_field
              ns={ns()}
              form={@form}
              field={:server_countries}
              sources={@sources}
              label={gettext("Server countries")}
            />
            <.text_field
              ns={ns()}
              form={@form}
              field={:server_regions}
              sources={@sources}
              label={gettext("Server regions")}
            />
            <.text_field
              ns={ns()}
              form={@form}
              field={:server_cities}
              sources={@sources}
              label={gettext("Server cities")}
            />
            <.text_field
              ns={ns()}
              form={@form}
              field={:server_hostnames}
              sources={@sources}
              label={gettext("Server hostnames")}
            />
          </div>
          <p class="label">
            {gettext("Comma-separated. Leave blank to let the provider choose.")}
          </p>
        </fieldset>

        <.field_row
          :if={@provider && @provider.port_forwarding?}
          field={:port_forwarding}
          label={gettext("Port forwarding")}
          sources={@sources}
          ns={ns()}
        >
          <.input
            field={@form[:port_forwarding]}
            id="vpn-field-port_forwarding"
            type="checkbox"
            container_class=""
            class="toggle toggle-primary"
            label={gettext("Ask the provider for a forwarded port")}
            disabled={locked?(@sources, :port_forwarding)}
          />
        </.field_row>
        <%!-- Without the toggle, a value saved for the previous provider would
             block Save with an error on a field the form no longer shows. --%>
        <input
          :if={!(@provider && @provider.port_forwarding?) and !locked?(@sources, :port_forwarding)}
          type="hidden"
          name={@form[:port_forwarding].name}
          value="false"
        />

        <fieldset
          :if={@env_vpn_names != []}
          class="fieldset bg-base-200 border border-base-300 rounded-box p-4"
        >
          <legend class="fieldset-legend">{gettext("Also set from environment")}</legend>
          <ul id="vpn-env-names" class="flex flex-wrap gap-2">
            <li :for={name <- @env_vpn_names}>
              <code class="badge badge-sm badge-outline font-mono">{name}</code>
            </li>
          </ul>
        </fieldset>

        <.confirmation confirm={@confirm} />

        <.admin_modal_actions>
          <button id="vpn-settings-cancel" type="button" class="btn" phx-click="close_vpn_settings">
            {gettext("Cancel")}
          </button>
          <button
            id="vpn-settings-save"
            type="submit"
            class={["btn", if(@confirm, do: "btn-warning", else: "btn-primary")]}
            phx-disable-with={gettext("Saving...")}
          >
            {if @confirm, do: gettext("Turn VPN off and save"), else: gettext("Save")}
          </button>
        </.admin_modal_actions>
      </.form>
    </.admin_modal>
    """
  end

  @doc """
  What the container still has to grant the VPN, with the compose lines that
  grant it. These need the container recreated, so the form cannot fix them.
  """
  attr :preflight, :map, required: true, doc: "the map from Preflight.read/1"

  def vpn_setup_card(assigns) do
    ~H"""
    <div id="vpn-setup-card" role="alert" class="alert alert-warning items-start">
      <.icon name="hero-wrench-screwdriver" class="size-5 shrink-0 mt-0.5" />
      <div class="min-w-0 space-y-2">
        <p class="font-semibold">{gettext("The container needs a few settings first")}</p>
        <p class="text-sm">
          {gettext(
            "Add these lines to the Mydia service in your compose file, then recreate the container. The VPN can be switched on once they are in place."
          )}
        </p>
        <ul class="text-sm list-disc ms-5">
          <li :if={@preflight[:net_admin] == :missing}>{gettext("Missing: NET_ADMIN capability")}</li>
          <li :if={@preflight[:tun] == :missing}>{gettext("Missing: TUN device")}</li>
          <li :if={@preflight[:src_valid_mark] == :missing}>
            {gettext("Missing: src_valid_mark sysctl")}
          </li>
          <li :if={@preflight[:split_group] == :missing}>
            {gettext(
              "Missing: the mydia-torrent and mydia-vpn groups (pick another PGID if it collides with them)"
            )}
          </li>
        </ul>
        <pre
          class="text-xs bg-base-100 text-base-content rounded-box p-3 whitespace-pre-wrap break-all"
          phx-no-curly-interpolation
        >cap_add: [NET_ADMIN]
    devices: [/dev/net/tun]
    sysctls: [net.ipv4.conf.all.src_valid_mark=1]</pre>
      </div>
    </div>
    """
  end

  attr :form, Phoenix.HTML.Form, required: true
  attr :sources, :map, required: true
  attr :vpn_type, :string, required: true
  attr :saved_secrets, :map, required: true
  attr :replacing, :list, required: true
  attr :typed_secrets, :list, required: true

  defp credential_fields(assigns) do
    ~H"""
    <%= if @vpn_type == "wireguard" do %>
      <.secret_field
        form={@form}
        field={:wireguard_private_key}
        label={gettext("WireGuard private key")}
        sources={@sources}
        saved_secrets={@saved_secrets}
        replacing={@replacing}
        typed_secrets={@typed_secrets}
      />
      <.text_field
        ns={ns()}
        form={@form}
        field={:wireguard_addresses}
        sources={@sources}
        label={gettext("WireGuard addresses")}
        placeholder="10.64.0.2/32"
      />
    <% else %>
      <div class="grid grid-cols-1 sm:grid-cols-2 gap-4">
        <.text_field
          ns={ns()}
          form={@form}
          field={:openvpn_user}
          sources={@sources}
          label={gettext("OpenVPN username")}
          autocomplete="off"
        />
        <.secret_field
          form={@form}
          field={:openvpn_password}
          label={gettext("OpenVPN password")}
          sources={@sources}
          saved_secrets={@saved_secrets}
          replacing={@replacing}
          typed_secrets={@typed_secrets}
        />
      </div>
    <% end %>
    """
  end

  @doc """
  A secret input that is never bound to a value. A saved secret shows "Saved"
  and a Replace button; a typed one stays in the browser
  (`phx-update="ignore"`) until the form is submitted.
  """
  attr :form, Phoenix.HTML.Form, required: true
  attr :field, :atom, required: true
  attr :label, :string, required: true
  attr :sources, :map, required: true
  attr :saved_secrets, :map, required: true
  attr :replacing, :list, required: true
  attr :typed_secrets, :list, required: true

  def secret_field(assigns) do
    field = assigns.field
    saved? = Map.get(assigns.saved_secrets, field, false)

    assigns =
      assigns
      |> assign(:id, field_id(@ns, field))
      |> assign(:locked?, locked?(assigns.sources, field))
      |> assign(:show_saved?, saved? and field not in assigns.replacing)
      |> assign(:errors, secret_errors(assigns.form, field, assigns.typed_secrets))

    ~H"""
    <%!-- The label points at the input only when one is rendered. --%>
    <.field_row
      field={@field}
      label={@label}
      sources={@sources}
      ns={ns()}
      for={if(@locked? or @show_saved?, do: nil, else: @id)}
    >
      <%= cond do %>
        <% @locked? -> %>
          <p class="text-sm text-base-content/70">{gettext("Set in the environment")}</p>
        <% @show_saved? -> %>
          <div class="flex items-center gap-2">
            <span class="badge badge-success badge-soft gap-1">
              <.icon name="hero-lock-closed" class="size-3" /> {gettext("Saved")}
            </span>
            <button
              id={"vpn-secret-replace-#{@field}"}
              type="button"
              class="btn btn-sm border-base-content/20"
              phx-click="replace_vpn_secret"
              phx-value-field={@field}
            >
              {gettext("Replace")}
            </button>
          </div>
        <% true -> %>
          <%!-- Never bound to a value: the typed secret stays in the browser across re-renders. --%>
          <div id={"#{@id}-wrapper"} phx-update="ignore">
            <input
              type="password"
              id={@id}
              name={@form[@field].name}
              value=""
              autocomplete="new-password"
              class={[
                "w-full input bg-base-200/50 transition-colors duration-150 focus:bg-base-100",
                @errors != [] && "input-error"
              ]}
            />
          </div>
          <p :for={msg <- @errors} class="label text-error">
            <.icon name="hero-exclamation-circle" class="size-4" /> {msg}
          </p>
      <% end %>
    </.field_row>
    """
  end

  attr :provider, :map, required: true
  attr :vpn_type, :string, required: true

  defp extra_env_note(assigns) do
    assigns =
      assign(assigns, :names, Providers.extra_env(assigns.provider.name, assigns.vpn_type))

    ~H"""
    <div
      :if={@names != []}
      id="vpn-extra-env"
      role="note"
      class="alert alert-info alert-soft text-sm items-start"
    >
      <.icon name="hero-information-circle" class="size-5 shrink-0" />
      <div class="min-w-0 space-y-1">
        <p>
          {gettext(
            "%{provider} also needs these variables, which must be set in the container environment:",
            provider: @provider.label
          )}
        </p>
        <ul class="flex flex-wrap gap-2">
          <li :for={name <- @names}>
            <code class="font-mono text-xs break-all">MYDIA_VPN_{name}</code>
          </li>
        </ul>
      </div>
    </div>
    """
  end

  attr :confirm, :any, required: true

  defp confirmation(%{confirm: :vpn_off} = assigns) do
    ~H"""
    <div id="vpn-confirm-off" role="alert" class="alert alert-warning items-start">
      <.icon name="hero-exclamation-triangle" class="size-5 shrink-0" />
      <p class="text-sm">
        {gettext(
          "Whatever goes through the VPN will connect without it, from this server's own address. Save again to turn the VPN off."
        )}
      </p>
    </div>
    """
  end

  defp confirmation(assigns), do: ~H""

  ## Helpers

  defp ns, do: @ns

  defp preflight_map({:ok, map}), do: map
  defp preflight_map(_), do: nil

  # The type the form will submit: the chosen one when the provider offers it,
  # otherwise the provider's first.
  defp effective_type(nil, type), do: type

  defp effective_type(provider, type) when is_binary(type) and type != "" do
    if type in provider.types, do: type, else: hd(provider.types)
  end

  defp effective_type(provider, _type), do: hd(provider.types)

  defp type_label("wireguard"), do: "WireGuard"
  defp type_label("openvpn"), do: "OpenVPN"
  defp type_label(other), do: other

  defp base_errors(form) do
    for {:base, error} <- form.errors, do: translate_error(error)
  end

  # Secret params are stripped from the changeset, so `used_input?/1` never
  # sees them. Show the error only once the form has been edited and the user
  # has not typed a value the server cannot see on this event.
  defp secret_errors(form, field, typed_secrets) do
    if form.params != %{} and field not in typed_secrets do
      for {^field, error} <- form.errors, do: translate_error(error)
    else
      []
    end
  end
end
