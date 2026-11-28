defmodule Mydia.Net.Proxy.VpnUnavailable do
  @moduledoc """
  Returned instead of a response when a request would use the built-in VPN's
  proxy but the VPN cannot carry it.

  `Mydia.Net.Proxy.route/3` produces it and `Mydia.Net.ProxyAdapter` hands it
  back to Req without opening any connection, so a proxy target of `:vpn` never
  falls back to direct. `reason` is `:vpn_down` (the VPN is configured but not
  ready) or `:vpn_target_without_vpn` (the VPN is not configured at all).
  """

  defexception [:reason]

  @type t :: %__MODULE__{reason: term()}

  @impl true
  def message(%__MODULE__{reason: :vpn_down}), do: "Built-in VPN is not connected"

  def message(%__MODULE__{reason: :vpn_target_without_vpn}),
    do: "Proxy target is the built-in VPN but the VPN is not configured"

  def message(%__MODULE__{reason: reason}), do: "Built-in VPN is not ready: #{inspect(reason)}"
end
