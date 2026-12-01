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
  `:proxy_leak_detected`.

  The message shows up in indexer errors and on the Proxy row, about a request,
  so it has its own copy rather than `Mydia.Vpn.Status.describe_known/1`'s,
  which is written for the VPN and torrent rows and talks about torrents.
  """

  defexception [:reason]

  @type t :: %__MODULE__{reason: term()}

  @paused "Requests that use the built-in VPN are paused until it reconnects"

  @impl true
  def message(%__MODULE__{reason: :vpn_down}), do: "Built-in VPN is not connected"

  def message(%__MODULE__{reason: :vpn_target_without_vpn}),
    do: "Proxy target is the built-in VPN but the VPN is not configured"

  def message(%__MODULE__{reason: :vpn_connecting}), do: "Built-in VPN is connecting"

  def message(%__MODULE__{reason: :proxy_leak_detected}),
    do: "Proxy leak check failed; requests that use the built-in VPN are refused"

  def message(%__MODULE__{reason: reason}) do
    case describe_reason(reason) do
      nil -> "Built-in VPN is not ready: #{inspect(reason)}"
      why -> "#{@paused}: #{why}"
    end
  end

  @doc """
  A short, lower-case description of why the VPN cannot carry requests, with
  no trailing period, or nil for a reason it does not know. Never mentions
  torrents: the Proxy row's paused line uses it as well.
  """
  @spec describe_reason(term()) :: String.t() | nil
  def describe_reason(:vpn_down), do: "the VPN tunnel is down"

  def describe_reason({:vpn_down, last_log}),
    do: "the VPN tunnel is down (last VPN log: #{last_log})"

  def describe_reason(:vpn_connecting), do: "the VPN tunnel is connecting"
  def describe_reason(:vpn_target_without_vpn), do: "the built-in VPN is not configured"
  def describe_reason(:proxy_leak_detected), do: "the proxy leak check failed"

  def describe_reason(:missing_net_admin),
    do: "the Mydia container lacks the NET_ADMIN capability"

  def describe_reason(:missing_tun), do: "the Mydia container has no /dev/net/tun device"

  def describe_reason(:missing_sys_admin),
    do: "the Mydia container lacks the SYS_ADMIN capability"

  def describe_reason(:missing_pasta), do: "the Mydia image is missing pasta"

  def describe_reason(:vpn_exec_unusable),
    do: "the VPN helper cannot enter the VPN namespace (no-new-privileges, or SETFCAP missing)"

  def describe_reason(:mydia_is_root), do: "Mydia runs as root (PUID=0)"

  def describe_reason({:reserved_variable, name}),
    do: "MYDIA_VPN_#{name} is set by Mydia itself"

  def describe_reason({:vpn_auth_failed, message}),
    do: "the VPN provider rejected the login (#{message})"

  def describe_reason({:vpn_settings_write_failed, posix}),
    do: "could not write the VPN settings file (#{:file.format_error(posix)})"

  def describe_reason({:vpn_settings_rejected, keys}),
    do: "the VPN service ignored settings Mydia wrote (#{Enum.join(keys, ", ")})"

  def describe_reason(:vpn_apply_timeout),
    do: "the VPN service did not pick up the new settings"

  def describe_reason(:vpn_applying), do: "the new VPN settings are being applied"

  def describe_reason({:preflight_unreadable, posix}),
    do: "could not read the container's VPN capability check (#{:file.format_error(posix)})"

  def describe_reason(:vpn_unreachable), do: "the VPN service is not answering"
  def describe_reason(:leak_detected), do: "the VPN leak check failed"

  def describe_reason({:leak_check_failed, message}),
    do: "the VPN leak check failed (#{message})"

  def describe_reason({:leak_check_unreachable, message}),
    do: "the VPN leak check could not reach the relay (#{message})"

  def describe_reason({:proxy_leak_check_failed, message}),
    do: "could not confirm requests through the VPN's proxy leave through the VPN (#{message})"

  def describe_reason({:proxy_leak_check_unreachable, message}),
    do: "could not reach the relay through the VPN's proxy (#{message})"

  def describe_reason({:port_forward_failed, message}),
    do: "port forwarding failed (#{message})"

  def describe_reason({:start_failed, reason}),
    do: "the built-in VPN failed to start (#{inspect(reason)})"

  def describe_reason({:moved_config_key, _old, new}),
    do: "a VPN setting in the YAML file is in its old place; it is now vpn.#{new}"

  def describe_reason(_other), do: nil
end
