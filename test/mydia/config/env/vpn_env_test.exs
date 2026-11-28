defmodule Mydia.Config.Env.VpnEnvTest do
  use ExUnit.Case, async: true

  alias Mydia.Config.Env.VpnEnv

  defp env(map), do: fn name -> Map.get(map, name) end

  test "a provider implies enabled and is downcased" do
    assert VpnEnv.load(env(%{"MYDIA_VPN_SERVICE_PROVIDER" => " ProtonVPN "})) ==
             %{enabled: true, provider: "protonvpn"}
  end

  test "blank values are omitted" do
    assert VpnEnv.load(
             env(%{"MYDIA_VPN_SERVICE_PROVIDER" => "  ", "MYDIA_VPN_OPENVPN_USER" => ""})
           ) ==
             %{}
  end

  test "reads every other variable" do
    loaded =
      VpnEnv.load(
        env(%{
          "MYDIA_VPN_VPN_TYPE" => "WireGuard",
          "MYDIA_VPN_OPENVPN_USER" => "u",
          "MYDIA_VPN_OPENVPN_PASSWORD" => "p",
          "MYDIA_VPN_WIREGUARD_PRIVATE_KEY" => "k",
          "MYDIA_VPN_WIREGUARD_ADDRESSES" => "10.0.0.2/32",
          "MYDIA_VPN_SERVER_COUNTRIES" => "Atlantis",
          "MYDIA_VPN_SERVER_REGIONS" => "r",
          "MYDIA_VPN_SERVER_CITIES" => "c",
          "MYDIA_VPN_SERVER_HOSTNAMES" => "h"
        })
      )

    assert loaded == %{
             type: "wireguard",
             openvpn_user: "u",
             openvpn_password: "p",
             wireguard_private_key: "k",
             wireguard_addresses: "10.0.0.2/32",
             server_countries: "Atlantis",
             server_regions: "r",
             server_cities: "c",
             server_hostnames: "h"
           }
  end

  test "port forwarding accepts on and drops junk" do
    assert VpnEnv.load(env(%{"MYDIA_VPN_VPN_PORT_FORWARDING" => "on"})).port_forwarding == true

    refute Map.has_key?(
             VpnEnv.load(env(%{"MYDIA_VPN_VPN_PORT_FORWARDING" => "maybe"})),
             :port_forwarding
           )
  end
end
