defmodule Mydia.Net.Proxy.VpnUnavailableError do
  @moduledoc """
  Returned instead of a response when a request would use the built-in VPN's
  proxy but the VPN cannot carry it.

  `Mydia.Net.Proxy.route/3` produces it and `Mydia.Net.ProxyAdapter` hands it
  back to Req without opening any connection, so a proxy target of `:vpn` never
  falls back to direct. `reason` is `:vpn_target_without_vpn` (the VPN is not
  configured at all), `:vpn_down` (no VPN status to say more), or the VPN's
  own reason from `Mydia.Vpn.proxy_blocking_reason/0`: `:vpn_connecting`, a
  tunnel failure, or a failed proxy-side leak check such as
  `:proxy_leak_detected`. VPN reasons take their copy from
  `Mydia.Vpn.Status.describe_known/1`.
  """

  defexception [:reason]

  @type t :: %__MODULE__{reason: term()}

  @impl true
  def message(%__MODULE__{reason: :vpn_down}), do: "Built-in VPN is not connected"

  def message(%__MODULE__{reason: :vpn_target_without_vpn}),
    do: "Proxy target is the built-in VPN but the VPN is not configured"

  def message(%__MODULE__{reason: :vpn_connecting}), do: "Built-in VPN is connecting"

  def message(%__MODULE__{reason: reason}) do
    case Mydia.Vpn.Status.describe_known(reason) do
      nil -> "Built-in VPN is not ready: #{inspect(reason)}"
      # Status copy ends sentences; this message is embedded in other errors.
      copy -> String.trim_trailing(copy, ".")
    end
  end
end
