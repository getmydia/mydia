defmodule Mydia.Net.Proxy.VpnUnavailableErrorTest do
  use ExUnit.Case, async: true

  alias Mydia.Net.Proxy.VpnUnavailableError

  # Every reason `Mydia.Vpn.Status.describe_known/1` has a clause for.
  @vpn_reasons [
    :missing_net_admin,
    :missing_tun,
    :missing_sys_admin,
    :missing_pasta,
    :vpn_exec_unusable,
    :mydia_is_root,
    {:reserved_variable, "HTTPPROXY"},
    {:vpn_auth_failed, "bad credentials"},
    :vpn_down,
    {:vpn_down, "last log line"},
    :vpn_connecting,
    {:vpn_settings_write_failed, :eacces},
    {:vpn_settings_rejected, ["X"]},
    :vpn_apply_timeout,
    :vpn_applying,
    {:preflight_unreadable, :eacces},
    :vpn_unreachable,
    :leak_detected,
    {:leak_check_failed, "timeout"},
    {:leak_check_unreachable, "socket closed"},
    :proxy_leak_detected,
    {:proxy_leak_check_failed, "timeout"},
    {:proxy_leak_check_unreachable, "econnrefused"},
    :vpn_target_without_vpn,
    {:port_forward_failed, "no port"},
    {:start_failed, :boom},
    {:moved_config_key, "vpn_provider", "provider"}
  ]

  # Reasons whose message predates the request-oriented copy and is kept.
  @kept %{
    vpn_down: "Built-in VPN is not connected",
    vpn_target_without_vpn: "Proxy target is the built-in VPN but the VPN is not configured",
    vpn_connecting: "Built-in VPN is connecting",
    proxy_leak_detected: "Proxy leak check failed; requests that use the built-in VPN are refused"
  }

  defp message(reason), do: Exception.message(%VpnUnavailableError{reason: reason})

  test "the list covers every reason the VPN status describes" do
    for reason <- @vpn_reasons do
      assert Mydia.Vpn.Status.describe_known(reason), inspect(reason)
    end
  end

  test "no message or reason description mentions torrents" do
    for reason <- @vpn_reasons do
      refute message(reason) =~ ~r/torrent/i, inspect(reason)
      refute VpnUnavailableError.describe_reason(reason) =~ ~r/torrent/i, inspect(reason)
    end
  end

  test "the four established messages are unchanged" do
    for {reason, copy} <- @kept, do: assert(message(reason) == copy)
  end

  test "every other VPN reason says requests are paused, then why" do
    for reason <- @vpn_reasons, not Map.has_key?(@kept, reason) do
      assert message(reason) ==
               "Requests that use the built-in VPN are paused until it reconnects: " <>
                 VpnUnavailableError.describe_reason(reason),
             inspect(reason)
    end

    assert message(:missing_tun) =~ "/dev/net/tun"
    assert message({:proxy_leak_check_unreachable, "econnrefused"}) =~ "econnrefused"
  end

  test "an unknown reason is named" do
    assert message(:leak_check) == "Built-in VPN is not ready: :leak_check"
  end
end
