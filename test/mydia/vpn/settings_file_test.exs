defmodule Mydia.Vpn.SettingsFileTest do
  use ExUnit.Case, async: true

  alias Mydia.Config.Schema.Vpn
  alias Mydia.Vpn.{Config, SettingsFile}

  @key "a=b$c 'd\""

  defp config(fields, opts \\ []) do
    %Config{
      enabled?: Keyword.get(opts, :enabled?, true),
      section: struct!(Vpn, fields),
      tunnel_torrents?: Keyword.get(opts, :tunnel_torrents?, true),
      gluetun_dir: Keyword.get(opts, :dir, "/config/gluetun")
    }
  end

  defp mullvad(extra \\ []) do
    [provider: "mullvad", type: "wireguard", wireguard_private_key: @key] ++ extra
  end

  test "path/1 is settings/settings.env under the gluetun dir" do
    assert SettingsFile.path(config([], dir: "/x/y")) == "/x/y/settings/settings.env"
  end

  test "render/2 writes the allowlisted keys in order" do
    assert SettingsFile.render(config(mullvad()), %{}) ==
             "VPN_ENABLED=true\nVPN_SERVICE_PROVIDER=mullvad\nVPN_TYPE=wireguard\n" <>
               "WIREGUARD_PRIVATE_KEY=#{@key}\nCONTROL_PORT=47800\nPROXY_PORT=47801\nAPI_PORT=3030\n" <>
               "TUNNEL_TORRENTS=1\n"
  end

  test "TUNNEL_TORRENTS follows whether torrents go through the VPN" do
    assert SettingsFile.render(config(mullvad(), tunnel_torrents?: true), %{}) =~
             "TUNNEL_TORRENTS=1\n"

    assert SettingsFile.render(config(mullvad(), tunnel_torrents?: false), %{}) =~
             "TUNNEL_TORRENTS=0\n"
  end

  test "a port whose env var is set is left out, API_PORT never is" do
    out =
      SettingsFile.render(config(mullvad()), %{
        "MYDIA_VPN_CONTROL_PORT" => "50000",
        "MYDIA_VPN_PROXY_PORT" => "50001"
      })

    refute out =~ "CONTROL_PORT"
    refute out =~ "PROXY_PORT"
    assert out =~ "API_PORT=3030\n"
  end

  test "render/2 omits fields whose env var is set" do
    out = SettingsFile.render(config(mullvad()), %{"MYDIA_VPN_WIREGUARD_PRIVATE_KEY" => "x"})
    refute out =~ "WIREGUARD_PRIVATE_KEY"
    assert out =~ "VPN_SERVICE_PROVIDER=mullvad"
  end

  test "a blank env value does not count as set" do
    out = SettingsFile.render(config(mullvad()), %{"MYDIA_VPN_WIREGUARD_PRIVATE_KEY" => "  "})
    assert out =~ "WIREGUARD_PRIVATE_KEY="
  end

  test "render/2 is exactly VPN_ENABLED=false when the VPN is off" do
    assert SettingsFile.render(config(mullvad(), enabled?: false), %{}) == "VPN_ENABLED=false\n"

    assert SettingsFile.render(config(mullvad(), enabled?: false, tunnel_torrents?: false), %{}) ==
             "VPN_ENABLED=false\n"
  end

  test "port forwarding is on only when true" do
    assert SettingsFile.render(config(mullvad(port_forwarding: true)), %{}) =~
             "VPN_PORT_FORWARDING=on\n"

    refute SettingsFile.render(config(mullvad(port_forwarding: false)), %{}) =~
             "VPN_PORT_FORWARDING"
  end

  test "blank values are omitted and the remaining keys keep their order" do
    out =
      SettingsFile.render(
        config(
          provider: "protonvpn",
          type: "openvpn",
          openvpn_user: "u",
          openvpn_password: "p",
          wireguard_addresses: "",
          server_countries: "Sweden",
          server_regions: nil,
          server_cities: "Oslo",
          server_hostnames: "h1"
        ),
        %{}
      )

    assert out ==
             "VPN_ENABLED=true\nVPN_SERVICE_PROVIDER=protonvpn\nVPN_TYPE=openvpn\n" <>
               "OPENVPN_USER=u\nOPENVPN_PASSWORD=p\nSERVER_COUNTRIES=Sweden\n" <>
               "SERVER_CITIES=Oslo\nSERVER_HOSTNAMES=h1\n" <>
               "CONTROL_PORT=47800\nPROXY_PORT=47801\nAPI_PORT=3030\nTUNNEL_TORRENTS=1\n"
  end

  test "render/2 raises on a newline without leaking the value" do
    err =
      assert_raise ArgumentError, fn ->
        SettingsFile.render(config(mullvad(openvpn_password: "sekrit\nINJECT=1")), %{})
      end

    refute err.message =~ "sekrit"
  end

  test "render/2 raises past the 65536 bytes the root-side loop reads, without the value" do
    long = String.duplicate("k", 10_000)

    fields =
      mullvad(
        wireguard_private_key: long,
        wireguard_addresses: long,
        server_countries: long,
        server_regions: long,
        server_cities: long,
        server_hostnames: long,
        openvpn_user: long
      )

    err = assert_raise ArgumentError, fn -> SettingsFile.render(config(fields), %{}) end
    assert err.message =~ "65536"
    refute err.message =~ "kkkk"

    # Just under the limit still renders.
    fits = mullvad(server_countries: String.duplicate("k", 60_000))
    assert byte_size(SettingsFile.render(config(fits), %{})) <= 65_536
  end

  test "hash/1 is lowercase sha256 hex" do
    assert SettingsFile.hash("abc") ==
             "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
  end

  @tag :tmp_dir
  test "write/2 writes mode 600 with no temp file left", %{tmp_dir: dir} do
    cfg = config(mullvad(), dir: dir)
    content = SettingsFile.render(cfg, %{})

    assert {:ok, hash} = SettingsFile.write(cfg, %{})
    assert hash == SettingsFile.hash(content)
    assert File.read!(SettingsFile.path(cfg)) == content
    assert File.stat!(SettingsFile.path(cfg)).mode |> Bitwise.band(0o777) == 0o600
    assert File.ls!(Path.join(dir, "settings")) == ["settings.env"]
  end

  @tag :tmp_dir
  test "write/2 keeps the settings directory private, new or existing", %{tmp_dir: dir} do
    mode = fn path -> File.stat!(path).mode |> Bitwise.band(0o777) end

    fresh = config(mullvad(), dir: Path.join(dir, "fresh"))
    assert {:ok, _} = SettingsFile.write(fresh, %{})
    assert mode.(Path.dirname(SettingsFile.path(fresh))) == 0o700
    assert mode.(SettingsFile.path(fresh)) == 0o600

    wide = config(mullvad(), dir: Path.join(dir, "wide"))
    File.mkdir_p!(Path.dirname(SettingsFile.path(wide)))
    File.chmod!(Path.dirname(SettingsFile.path(wide)), 0o755)
    assert {:ok, _} = SettingsFile.write(wide, %{})
    assert mode.(Path.dirname(SettingsFile.path(wide))) == 0o700
    assert mode.(SettingsFile.path(wide)) == 0o600
  end

  @tag :tmp_dir
  test "write/2 creates the gluetun dir and the settings subdir", %{tmp_dir: dir} do
    cfg = config(mullvad(), dir: Path.join(dir, "nested/gluetun"))
    assert {:ok, _} = SettingsFile.write(cfg, %{})
    assert File.exists?(Path.join(dir, "nested/gluetun/settings/settings.env"))
  end

  @tag :tmp_dir
  test "an identical second write leaves the file untouched", %{tmp_dir: dir} do
    cfg = config(mullvad(), dir: dir)
    {:ok, hash} = SettingsFile.write(cfg, %{})
    path = SettingsFile.path(cfg)
    File.touch!(path, {{2020, 1, 1}, {0, 0, 0}})
    before = File.stat!(path).mtime

    assert {:ok, ^hash} = SettingsFile.write(cfg, %{})
    assert File.stat!(path).mtime == before

    {:ok, other} = SettingsFile.write(config(mullvad(server_cities: "Oslo"), dir: dir), %{})
    refute other == hash
  end

  @tag :tmp_dir
  test "a read-only directory returns the posix error", %{tmp_dir: dir} do
    File.chmod!(dir, 0o500)
    on_exit(fn -> File.chmod(dir, 0o700) end)

    if File.touch(Path.join(dir, "probe")) == :ok do
      # running as root: permissions cannot be enforced here
      :ok
    else
      assert {:error, {:vpn_settings_write_failed, :eacces}} =
               SettingsFile.write(config(mullvad(), dir: dir), %{})
    end
  end
end
