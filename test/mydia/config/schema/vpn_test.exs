defmodule Mydia.Config.Schema.VpnTest do
  use ExUnit.Case, async: true

  alias Mydia.Config.Schema.Vpn

  test "provider and type are trimmed and downcased" do
    cs = Vpn.changeset(%Vpn{}, %{"provider" => " ProtonVPN ", "type" => "WireGuard"})

    assert cs.valid?
    assert Ecto.Changeset.get_field(cs, :provider) == "protonvpn"
    assert Ecto.Changeset.get_field(cs, :type) == "wireguard"
  end

  test "accepts every field" do
    attrs = %{
      enabled: true,
      provider: "mullvad",
      type: "openvpn",
      openvpn_user: "u",
      openvpn_password: "p",
      wireguard_private_key: "k",
      wireguard_addresses: "10.0.0.2/32",
      server_countries: "Atlantis",
      server_regions: "r",
      server_cities: "c",
      server_hostnames: "h",
      port_forwarding: true
    }

    cs = Vpn.changeset(%Vpn{}, attrs)
    assert cs.valid?

    for {field, value} <- attrs do
      assert Ecto.Changeset.get_field(cs, field) == value
    end
  end

  test "defaults" do
    vpn = %Vpn{}
    assert vpn.enabled == false
    assert vpn.port_forwarding == false
    assert vpn.provider == nil
  end

  test "rejects a non-boolean enabled or port_forwarding" do
    for field <- [:enabled, :port_forwarding] do
      cs = Vpn.changeset(%Vpn{}, %{field => "banana"})
      refute cs.valid?
      assert Keyword.has_key?(cs.errors, field)
    end
  end

  test "control and proxy ports must be valid ports" do
    assert %Vpn{}.control_port == 47_800
    assert %Vpn{}.proxy_port == 47_801

    for field <- ["control_port", "proxy_port"], bad <- [0, 65_536] do
      cs = Vpn.changeset(%Vpn{}, %{field => bad})
      refute cs.valid?
      assert Keyword.has_key?(cs.errors, String.to_existing_atom(field))
    end

    assert Vpn.changeset(%Vpn{}, %{"control_port" => "50000"}).valid?
  end

  test "secrets are redacted from inspect" do
    out = inspect(%Vpn{openvpn_password: "hunter2", wireguard_private_key: "wgkey123"})
    refute out =~ "hunter2"
    refute out =~ "wgkey123"
  end

  test "env_vars/0 has one row per field, enabled and provider sharing a variable" do
    rows = Vpn.env_vars()
    assert length(rows) == 14
    assert rows |> Enum.map(&elem(&1, 0)) |> Enum.uniq() |> length() == 14
    assert {:enabled, "MYDIA_VPN_SERVICE_PROVIDER"} in rows
    assert {:provider, "MYDIA_VPN_SERVICE_PROVIDER"} in rows
    assert {:type, "MYDIA_VPN_VPN_TYPE"} in rows
    assert {:port_forwarding, "MYDIA_VPN_VPN_PORT_FORWARDING"} in rows
    assert {:control_port, "MYDIA_VPN_CONTROL_PORT"} in rows
    assert {:proxy_port, "MYDIA_VPN_PROXY_PORT"} in rows
  end

  test "secret_fields/0" do
    assert Vpn.secret_fields() == [:openvpn_password, :wireguard_private_key]
  end

  test "is a section of the runtime config" do
    assert %Mydia.Config.Schema{}.vpn == nil
    assert Mydia.Config.Schema.defaults().vpn == %Vpn{}
  end
end
