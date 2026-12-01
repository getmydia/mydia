defmodule Mydia.Vpn.StatusTest do
  use ExUnit.Case, async: true

  alias Mydia.Vpn.Status

  setup do
    name = :"vpn_status_#{System.unique_integer([:positive])}"
    topic = "vpn:status:test:#{System.unique_integer([:positive])}"
    start_supervised!({Status, name: name, topic: topic})
    Phoenix.PubSub.subscribe(Mydia.PubSub, topic)
    %{name: name}
  end

  @up {:up, %{provider: "protonvpn", public_ip: "203.0.113.9", tunnel_ip: "10.2.0.2"}}

  test "starts off with both leak sides pending", %{name: name} do
    assert %Status{vpn: :off, port: nil, leak: %{torrent: :pending, proxy: :pending}} =
             Status.get(name)
  end

  test "the default topic is vpn:status" do
    assert Status.topic() == "vpn:status"
  end

  test "merge/2 writes several parts in one broadcast", %{name: name} do
    :ok = Status.merge(name, %{vpn: @up, leak: %{torrent: :skipped, proxy: :ok}})

    assert_receive {:vpn_status, %Status{vpn: {:up, _}, leak: %{proxy: :ok}}}
    refute_receive {:vpn_status, _}, 50
  end

  test "put/3 stores and broadcasts", %{name: name} do
    :ok = Status.put(name, :vpn, {:down, :missing_net_admin})
    assert %Status{vpn: {:down, :missing_net_admin}} = Status.get(name)
    assert_receive {:vpn_status, %Status{vpn: {:down, :missing_net_admin}}}
  end

  describe "blocking reasons" do
    test "the tunnel's state comes first" do
      status = %Status{vpn: {:down, :missing_tun}, leak: %{torrent: :ok, proxy: :ok}}
      assert Status.blocking_reason(status) == :missing_tun
      assert Status.torrent_blocking_reason(status) == :missing_tun
      assert Status.proxy_blocking_reason(status) == :missing_tun

      assert Status.torrent_blocking_reason(%Status{vpn: :connecting}) == :vpn_connecting
    end

    test "each side blocks only its own traffic" do
      status = %Status{vpn: @up, leak: %{torrent: {:error, :leak_detected}, proxy: :ok}}
      assert Status.torrent_blocking_reason(status) == :leak_detected
      assert Status.proxy_blocking_reason(status) == nil
      assert Status.proxy_ready?(status)

      status = %Status{vpn: @up, leak: %{torrent: :ok, proxy: {:error, :proxy_leak_detected}}}
      assert Status.torrent_blocking_reason(status) == nil
      assert Status.proxy_blocking_reason(status) == :proxy_leak_detected
      refute Status.proxy_ready?(status)
      assert Status.blocking_reason(status) == :proxy_leak_detected
    end

    test "a skipped torrent side never blocks; a pending side is still connecting" do
      status = %Status{vpn: @up, leak: %{torrent: :skipped, proxy: :pending}}
      assert Status.torrent_blocking_reason(status) == nil
      assert Status.proxy_blocking_reason(status) == :vpn_connecting
      refute Status.proxy_ready?(status)
    end

    test "a proxy side verified against the VPN address alone is ready; nothing else is" do
      status = %Status{vpn: @up, leak: %{torrent: :skipped, proxy: {:ok, :direct_unreachable}}}
      assert Status.proxy_ready?(status)
      assert Status.proxy_blocking_reason(status) == nil
      assert Status.blocking_reason(status) == nil

      refute Status.proxy_ready?(%{status | leak: %{torrent: :skipped, proxy: {:ok, :other}}})
      refute Status.proxy_ready?(%{status | leak: %{torrent: :skipped, proxy: :skipped}})
    end

    test "an off VPN blocks nothing overall" do
      assert Status.blocking_reason(%Status{}) == nil
    end
  end

  describe "describe/1" do
    test "every VPN reason has fix text" do
      reasons = [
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
        :vpn_unreachable,
        :leak_detected,
        {:leak_check_failed, "timeout"},
        {:leak_check_unreachable, "socket closed"},
        :proxy_leak_detected,
        {:proxy_leak_check_failed, "timeout"},
        {:proxy_leak_check_unreachable, "econnrefused"},
        :vpn_target_without_vpn,
        {:port_forward_failed, "no port"},
        {:vpn_settings_write_failed, :eacces},
        {:vpn_settings_rejected, ["X"]},
        :vpn_apply_timeout,
        :vpn_applying,
        {:preflight_unreadable, :eacces},
        {:start_failed, :boom},
        {:moved_config_key, "vpn_provider", "provider"}
      ]

      for reason <- reasons do
        message = Status.describe_known(reason)
        assert is_binary(message) and message != "", inspect(reason)
        refute message =~ "—"
      end

      assert Status.describe(:proxy_leak_detected) ==
               "Proxy leak check failed; requests that use the built-in VPN are refused."

      assert Status.describe(:vpn_target_without_vpn) ==
               "Proxy target is the built-in VPN but the VPN is not configured."

      assert Status.describe({:moved_config_key, "vpn_provider", "provider"}) ==
               "built_in_torrent.vpn_provider moved to vpn.provider in the YAML file."
    end

    test "the helper and root-user preflight reasons name their fix" do
      assert Status.describe(:vpn_exec_unusable) ==
               "The VPN helper cannot enter the VPN namespace. Remove `no-new-privileges` from the container's security options, and if you drop all capabilities and set PUID or PGID, also add `SETFCAP`. Then recreate the container. Torrents that go through the VPN are stopped until then."

      assert Status.describe(:mydia_is_root) ==
               "The built-in VPN cannot run while Mydia runs as root (PUID=0). Set PUID to a non-root user and recreate the container. Torrents that go through the VPN are stopped until then."
    end

    test "an unknown reason is nil from describe_known/1 and generic from describe/1" do
      assert Status.describe_known(:nope) == nil
      assert Status.describe(:nope) =~ ":nope"
    end
  end
end
