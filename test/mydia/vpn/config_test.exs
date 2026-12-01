defmodule Mydia.Vpn.ConfigTest do
  use ExUnit.Case, async: true

  alias Mydia.Config.Schema.Vpn
  alias Mydia.Vpn.Config

  defp load(fields, opts \\ []) do
    Config.from_runtime(
      struct!(Vpn, fields),
      Keyword.get(opts, :through_vpn, true),
      Keyword.get(opts, :env, %{}),
      Keyword.take(opts, [:port, :moved_keys, :api_port])
    )
  end

  test "defaults" do
    config = load([])
    refute config.enabled?
    assert config.provider == nil
    assert config.type == nil
    assert config.interface == "tun0"
    assert config.gluetun_dir == "/config/gluetun"
    assert config.env_vpn_names == []
    assert config.tunnel_torrents?
    assert config.port == 51413
    assert config.warnings == []
  end

  test "port defaults" do
    config = load([])
    assert {config.control_port, config.proxy_port, config.api_port} == {47800, 47801, 3030}
  end

  test "ports come from the section and the api_port option" do
    config = load([control_port: 50000], api_port: 4000)
    assert config.control_port == 50000
    assert config.api_port == 4000
  end

  test "control_url/1 and proxy_tuple/1" do
    config = load([])
    assert Config.control_url(config) == "http://127.0.0.1:47800"
    assert Config.proxy_tuple(config) == {:http, "127.0.0.1", 47801, []}
  end

  test "reads the section" do
    config = load(enabled: true, provider: "protonvpn", type: "openvpn")
    assert config.enabled?
    assert config.provider == "protonvpn"
    assert config.type == "openvpn"
    assert %Vpn{provider: "protonvpn"} = config.section
  end

  test "enabled follows the section's enabled, not the provider" do
    refute load(provider: "pia").enabled?
    assert load(enabled: true).enabled?
  end

  test "only an explicit through_vpn false keeps torrents off the tunnel" do
    assert load([], through_vpn: true).tunnel_torrents?
    assert load([], through_vpn: nil).tunnel_torrents?
    refute load([], through_vpn: false).tunnel_torrents?
  end

  test "the static port comes from the built-in client's listen port" do
    assert load([], port: 6881).port == 6881
    assert load([], port: nil).port == 51413
  end

  test "the interface follows the VPN type unless the env overrides it" do
    assert load(type: "wireguard").interface == "wg0"
    assert load(type: "openvpn").interface == "tun0"
    assert load(type: nil).interface == "tun0"

    env = %{"MYDIA_VPN_VPN_INTERFACE" => "tun5"}
    assert load([type: "wireguard"], env: env).interface == "tun5"
    assert load([type: "openvpn"], env: env).interface == "tun5"
    assert load([], env: %{"MYDIA_VPN_VPN_INTERFACE" => " "}).interface == "tun0"
  end

  test "env_vpn_names lists MYDIA_VPN_* variables the section does not cover" do
    env = %{
      "MYDIA_VPN_SERVER_NAMES" => "x",
      "MYDIA_VPN_OPENVPN_USER" => "u",
      "MYDIA_VPN_BLANK_ONE" => " "
    }

    assert load([], env: env).env_vpn_names == ["MYDIA_VPN_SERVER_NAMES"]

    env = %{"MYDIA_VPN_B" => "1", "MYDIA_VPN_A" => "1", "MYDIA_TORRENT_PORT" => "1"}
    assert load([], env: env).env_vpn_names == ["MYDIA_VPN_A", "MYDIA_VPN_B"]
  end

  test "reserved gluetun variables are reported, the HTTP proxy's included" do
    env = %{
      "MYDIA_VPN_DNS_SERVER" => "off",
      "MYDIA_VPN_HTTP_CONTROL_SERVER_AUTH_CONFIG_FILEPATH" => "/x",
      "MYDIA_VPN_HTTPPROXY" => "off",
      "MYDIA_VPN_HTTPPROXY_LISTENING_ADDRESS" => ":8888",
      "MYDIA_VPN_HTTPPROXY_STEALTH" => "off"
    }

    warnings = load([], env: env).warnings

    for name <-
          ~w(DNS_SERVER HTTP_CONTROL_SERVER_AUTH_CONFIG_FILEPATH HTTPPROXY HTTPPROXY_LISTENING_ADDRESS HTTPPROXY_STEALTH) do
      assert {:reserved_variable, name} in warnings
    end
  end

  # The root loop drops all of these; the warning is the only sign of it.
  test "firewall and proxy credential overrides are reported, every FIREWALL_ name included" do
    env = %{
      "MYDIA_VPN_FIREWALL" => "off",
      "MYDIA_VPN_FIREWALL_ENABLED_DISABLING_IT_SHOOTS_YOU_IN_YOUR_FOOT" => "off",
      "MYDIA_VPN_FIREWALL_OUTBOUND_SUBNETS" => "0.0.0.0/0",
      "MYDIA_VPN_HTTPPROXY_USER" => "me",
      "MYDIA_VPN_HTTPPROXY_PASSWORD" => "pw",
      "MYDIA_VPN_HTTPPROXY_LOG" => "on",
      "MYDIA_VPN_FIREWALLX" => "kept",
      "MYDIA_VPN_FIREWALL_VPN_INPUT_PORTS" => "51413"
    }

    warnings = load([], env: env).warnings

    for name <-
          ~w(FIREWALL FIREWALL_ENABLED_DISABLING_IT_SHOOTS_YOU_IN_YOUR_FOOT FIREWALL_OUTBOUND_SUBNETS HTTPPROXY_USER HTTPPROXY_PASSWORD HTTPPROXY_LOG) do
      assert {:reserved_variable, name} in warnings
    end

    refute {:reserved_variable, "FIREWALLX"} in warnings
    # Passed through by the loop, for a port forwarded by hand.
    refute {:reserved_variable, "FIREWALL_VPN_INPUT_PORTS"} in warnings
    assert length(warnings) == 6
  end

  describe "proxy_auth_headers/1" do
    @describetag :tmp_dir

    test "reads user:password into a Basic proxy-authorization header", %{tmp_dir: dir} do
      File.write!(Path.join(dir, "proxyauth"), "mydia:s3cret\n")

      assert Config.proxy_auth_headers(dir) ==
               {:ok, [{"proxy-authorization", "Basic " <> Base.encode64("mydia:s3cret")}]}
    end

    test "a missing or malformed file is an error", %{tmp_dir: dir} do
      assert Config.proxy_auth_headers(dir) == :error

      for body <- ["", "mydia", "mydia:", ":pw\n"] do
        File.write!(Path.join(dir, "proxyauth"), body)
        assert Config.proxy_auth_headers(dir) == :error, inspect(body)
      end
    end
  end

  test "YAML keys moved out of built_in_torrent are warnings" do
    config = load([], moved_keys: [{"vpn_provider", "provider"}, {"vpn_type", "type"}])

    assert {:moved_config_key, "vpn_provider", "provider"} in config.warnings
    assert {:moved_config_key, "vpn_type", "type"} in config.warnings
  end

  describe "restart_key/1" do
    test "every off config has the same key" do
      assert Config.restart_key(load(provider: "pia")) == Config.restart_key(load([]))

      assert Config.restart_key(load([], through_vpn: false, port: 1)) ==
               Config.restart_key(load([]))
    end

    test "with the VPN on, any VPN field changes it" do
      base = load(enabled: true, provider: "mullvad")

      for change <- [[provider: "pia"], [server_countries: "Atlantis"], [type: "wireguard"]] do
        refute Config.restart_key(load([enabled: true, provider: "mullvad"] ++ change)) ==
                 Config.restart_key(base),
               inspect(change)
      end

      refute Config.restart_key(load([enabled: true, provider: "mullvad"], through_vpn: false)) ==
               Config.restart_key(base)
    end

    test "ignores warnings" do
      config = load(enabled: true)
      warned = %{config | warnings: [{:reserved_variable, "DNS_SERVER"}]}
      assert Config.restart_key(warned) == Config.restart_key(config)
    end

    test "the static port counts only while torrents are tunneled" do
      on = [enabled: true]
      refute Config.restart_key(load(on, port: 1)) == Config.restart_key(load(on, port: 2))

      assert Config.restart_key(load(on, port: 1, through_vpn: false)) ==
               Config.restart_key(load(on, port: 2, through_vpn: false))
    end
  end
end
