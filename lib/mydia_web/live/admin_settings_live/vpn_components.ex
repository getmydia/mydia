defmodule MydiaWeb.AdminSettingsLive.VpnComponents do
  @moduledoc """
  The built-in VPN row of Admin Settings. Its edit modal is
  `MydiaWeb.AdminSettingsLive.VpnFormComponents`; values and writes live in
  `Mydia.Vpn.Settings` and events are handled by
  `MydiaWeb.AdminSettingsLive.VpnSettings`.
  """
  use MydiaWeb, :html

  alias Mydia.Vpn.Status, as: VpnStatus
  alias MydiaWeb.VpnStatusComponents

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
  defp state_text(true, status), do: status |> VpnStatusComponents.vpn_tile() |> tile_text()

  defp tile_text({value, nil}), do: value
  defp tile_text({value, desc}), do: "#{value}: #{desc}"

  defp leak_text(:ok), do: gettext("verified")
  defp leak_text(:skipped), do: gettext("not tunneled")
  defp leak_text(:pending), do: gettext("being checked")
  defp leak_text({:error, reason}), do: gettext("failed. %{why}", why: VpnStatus.describe(reason))
end
