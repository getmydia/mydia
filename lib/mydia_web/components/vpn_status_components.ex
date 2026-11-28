defmodule MydiaWeb.VpnStatusComponents do
  @moduledoc """
  How the built-in VPN's status reads as a tile value and a tone. Shared by the
  VPN row on Admin Settings and the built-in client's panel on Admin Download
  Clients.
  """
  use MydiaWeb, :html

  alias Mydia.Vpn.Providers
  alias Mydia.Vpn.Status, as: VpnStatus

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
end
