defmodule Mydia.Vpn.ProvidersTest do
  use ExUnit.Case, async: true

  alias Mydia.Vpn.Providers

  test "gluetun_version/0 matches the vendored VERSION file" do
    assert Providers.gluetun_version() == String.trim(File.read!("vendor/gluetun/VERSION"))
  end

  test "every provider supports at least one known type" do
    for p <- Providers.all() do
      assert p.types != [], p.name
      assert Enum.all?(p.types, &(&1 in ["openvpn", "wireguard"])), p.name
      assert p.label != "", p.name
    end
  end

  test "names are unique and exclude custom and example" do
    names = Enum.map(Providers.all(), & &1.name)
    assert names == Enum.uniq(names)
    refute "custom" in names
    refute "example" in names
  end

  test "protonvpn supports both types with port forwarding" do
    assert %{types: types, port_forwarding?: true} = Providers.get("protonvpn")
    assert Enum.sort(types) == ["openvpn", "wireguard"]
  end

  test "private internet access is OpenVPN-only with port forwarding" do
    assert %{types: ["openvpn"], port_forwarding?: true} =
             Providers.get("private internet access")
  end

  test "pia is gluetun's alias for private internet access, matched like gluetun" do
    pia = Providers.get("private internet access")
    assert Providers.get("pia") == pia
    assert Providers.get(" PIA ") == pia
    assert Providers.get("ProtonVPN") == Providers.get("protonvpn")
  end

  test "mullvad has no port forwarding" do
    assert %{port_forwarding?: false} = Providers.get("mullvad")
  end

  test "extra_env/2 names what the form cannot supply for the chosen type" do
    assert Providers.extra_env("cyberghost", "openvpn") == ["OPENVPN_CERT", "OPENVPN_KEY"]

    assert Providers.extra_env("vpnsecure", "openvpn") ==
             ["OPENVPN_CERT", "OPENVPN_ENCRYPTED_KEY", "OPENVPN_KEY_PASSPHRASE"]

    assert Providers.extra_env("airvpn", "openvpn") == ["OPENVPN_CERT", "OPENVPN_KEY"]
    assert Providers.extra_env("airvpn", "wireguard") == ["WIREGUARD_PRESHARED_KEY"]
    assert Providers.extra_env("mullvad", "wireguard") == []
    assert Providers.extra_env("mullvad", "openvpn") == []
  end

  test "extra_env/2 treats a nil type as the first supported one and resolves aliases" do
    assert Providers.extra_env("airvpn", nil) == ["OPENVPN_CERT", "OPENVPN_KEY"]
    assert Providers.extra_env("pia", nil) == []
    assert Providers.extra_env("nope", nil) == []
    assert Providers.extra_env(nil, "openvpn") == []
  end

  test "get/1 returns nil for unknown names" do
    assert Providers.get("nope") == nil
    assert Providers.get(nil) == nil
  end
end
