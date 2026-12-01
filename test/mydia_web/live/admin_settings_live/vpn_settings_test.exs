defmodule MydiaWeb.AdminSettingsLive.VpnSettingsTest do
  # Rewrites the cached runtime config (app env) on save and publishes the
  # VPN's config and status where the page reads them (persistent_term, a
  # registered process), so it cannot run async.
  use MydiaWeb.ConnCase, async: false

  import Phoenix.LiveViewTest
  import Mydia.AccountsFixtures

  alias Mydia.Settings
  alias Mydia.Test.FakeManager
  alias Mydia.Vpn.Config, as: VpnConfig
  alias Mydia.Vpn.Status, as: VpnStatus
  alias MydiaWeb.AdminSettingsLive.VpnFormComponents

  @moduletag :capture_log

  setup %{conn: conn} do
    previous = Application.get_env(:mydia, :runtime_config)

    on_exit(fn ->
      if previous,
        do: Application.put_env(:mydia, :runtime_config, previous),
        else: Application.delete_env(:mydia, :runtime_config)
    end)

    %{conn: log_in_user(conn, admin_user_fixture())}
  end

  defp put_row(field, value) do
    {:ok, _} =
      Settings.upsert_config_setting(%{key: "vpn.#{field}", value: value, category: :vpn})
  end

  defp open_modal(conn) do
    {:ok, view, _html} = live(conn, ~p"/admin/settings")
    view |> element("#vpn-edit") |> render_click()
    assert has_element?(view, "#vpn-settings-form")
    view
  end

  defp change(view, params) do
    render_change(element(view, "#vpn-settings-form"), %{"vpn" => params})
  end

  defp submit(view, params) do
    render_submit(element(view, "#vpn-settings-form"), %{"vpn" => params})
  end

  defp text(view, selector) do
    view |> element(selector) |> render() |> LazyHTML.from_fragment() |> LazyHTML.text()
  end

  describe "row" do
    test "renders on the settings page with the Experimental badge", %{conn: conn} do
      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      assert has_element?(view, "#vpn-settings-row")
      assert has_element?(view, "#vpn-experimental")
      assert text(view, "#vpn-state-value") =~ "Not configured"
    end

    test "shows the public IP while the tunnel is up", %{conn: conn} do
      start_supervised!({FakeManager, %VpnConfig{enabled?: true, provider: "mullvad"}})
      start_supervised!({VpnStatus, name: VpnStatus})

      VpnStatus.merge(VpnStatus, %{
        vpn: {:up, %{provider: "mullvad", public_ip: "203.0.113.7", tunnel_ip: "10.0.0.2"}},
        leak: %{torrent: :ok, proxy: :ok}
      })

      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      assert text(view, "#vpn-state-value") =~ "203.0.113.7"
      assert text(view, "#vpn-leak-torrent") =~ "verified"
      assert text(view, "#vpn-leak-proxy") =~ "verified"
    end

    test "shows the described reason while the tunnel is down, live", %{conn: conn} do
      start_supervised!({FakeManager, %VpnConfig{enabled?: true, provider: "mullvad"}})
      start_supervised!({VpnStatus, name: VpnStatus})
      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      VpnStatus.merge(VpnStatus, %{vpn: {:down, :vpn_down}})
      _ = render(view)

      assert text(view, "#vpn-state-value") =~ "The VPN tunnel is down"
    end

    test "shows each leak side's result", %{conn: conn} do
      start_supervised!({FakeManager, %VpnConfig{enabled?: true, provider: "mullvad"}})
      start_supervised!({VpnStatus, name: VpnStatus})

      VpnStatus.merge(VpnStatus, %{
        vpn: {:up, %{provider: "mullvad", public_ip: "203.0.113.7", tunnel_ip: "10.0.0.2"}},
        leak: %{torrent: :skipped, proxy: {:error, :proxy_leak_detected}}
      })

      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      assert text(view, "#vpn-leak-torrent") =~ "not tunneled"
      assert text(view, "#vpn-leak-proxy") =~ "Proxy leak check failed"
    end

    test "says when the proxy was verified against the VPN address only", %{conn: conn} do
      start_supervised!({FakeManager, %VpnConfig{enabled?: true, provider: "mullvad"}})
      start_supervised!({VpnStatus, name: VpnStatus})

      VpnStatus.merge(VpnStatus, %{
        vpn: {:up, %{provider: "mullvad", public_ip: "203.0.113.7", tunnel_ip: "10.0.0.2"}},
        leak: %{torrent: :skipped, proxy: {:ok, :direct_unreachable}}
      })

      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      assert text(view, "#vpn-leak-proxy") =~ "verified against the VPN's public address only"
    end

    test "shows a VPN key moved in the YAML file, even with the VPN off", %{conn: conn} do
      warning = {:moved_config_key, "vpn_provider", "provider"}
      start_supervised!({FakeManager, %VpnConfig{enabled?: false, warnings: [warning]}})

      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      assert text(view, "#vpn-warnings") =~
               "built_in_torrent.vpn_provider moved to vpn.provider in the YAML file"
    end

    test "shows no warnings block without warnings", %{conn: conn} do
      start_supervised!({FakeManager, %VpnConfig{enabled?: false}})
      {:ok, view, _html} = live(conn, ~p"/admin/settings")
      refute has_element?(view, "#vpn-warnings")
    end
  end

  describe "form" do
    test "saving a provider writes vpn.provider with category :vpn", %{conn: conn} do
      view = open_modal(conn)

      submit(view, %{"provider" => "mullvad", "server_countries" => "Atlantis"})

      refute has_element?(view, "#vpn-modal")

      assert %{value: "mullvad", category: :vpn} =
               Settings.get_config_setting_by_key("vpn.provider")

      assert %{value: "Atlantis"} = Settings.get_config_setting_by_key("vpn.server_countries")
    end

    test "an invalid save keeps the modal open with the error", %{conn: conn} do
      view = open_modal(conn)

      submit(view, %{"provider" => "not-a-provider", "server_countries" => "Atlantis"})

      assert has_element?(view, "#vpn-modal")
      assert render(view) =~ "is not a supported provider"
      assert Settings.get_config_setting_by_key("vpn.server_countries") == nil
    end

    test "a single-type provider hides the type control and shows OpenVPN fields", %{conn: conn} do
      view = open_modal(conn)

      change(view, %{"provider" => "mullvad"})
      assert has_element?(view, "#vpn-type")

      change(view, %{"provider" => "private internet access"})
      refute has_element?(view, "#vpn-type")
      assert has_element?(view, "#vpn-field-openvpn_user")
      assert has_element?(view, "#vpn-field-openvpn_password")
      refute has_element?(view, "#vpn-field-wireguard_addresses")
      assert has_element?(view, "#vpn-field-port_forwarding")
    end

    test "choosing WireGuard on the type control swaps the credential fields", %{conn: conn} do
      view = open_modal(conn)
      change(view, %{"provider" => "mullvad"})

      render_click(element(view, "#vpn-type-wireguard"))

      assert has_element?(view, "#vpn-field-wireguard_addresses")
      assert has_element?(view, "#vpn-field-wireguard_private_key")
      refute has_element?(view, "#vpn-field-openvpn_user")
    end

    test "gluetun's pia alias shows the Private Internet Access fields", %{conn: conn} do
      view = open_modal(conn)
      change(view, %{"provider" => "pia"})

      assert has_element?(view, "#vpn-field-openvpn_user")
      assert has_element?(view, "#vpn-field-port_forwarding")

      assert has_element?(
               view,
               ~s(#vpn-field-provider option[value="private internet access"][selected])
             )
    end

    test "a provider needing extra variables names them", %{conn: conn} do
      view = open_modal(conn)
      change(view, %{"provider" => "vpn unlimited"})

      assert has_element?(view, "#vpn-extra-env", "MYDIA_VPN_OPENVPN_CERT")
      assert has_element?(view, "#vpn-extra-env", "MYDIA_VPN_OPENVPN_KEY")
    end

    test "a saved password is never rendered and offers Replace", %{conn: conn} do
      put_row("openvpn_password", "hunter2-secret-value")
      view = open_modal(conn)
      change(view, %{"provider" => "private internet access"})

      assert has_element?(view, "#vpn-secret-replace-openvpn_password")
      refute has_element?(view, "#vpn-field-openvpn_password")
      refute render(view) =~ "hunter2-secret-value"
      refute has_element?(view, "label[for='vpn-field-openvpn_password']")

      render_click(element(view, "#vpn-secret-replace-openvpn_password"))
      assert has_element?(view, "#vpn-field-openvpn_password[value='']")
      assert has_element?(view, "label[for='vpn-field-openvpn_password']")
      refute render(view) =~ "hunter2-secret-value"
    end

    test "a typed secret is not echoed back after validation", %{conn: conn} do
      view = open_modal(conn)

      change(view, %{
        "provider" => "private internet access",
        "openvpn_password" => "typed-secret-xyz"
      })

      refute render(view) =~ "typed-secret-xyz"
    end

    test "switching to a provider without port forwarding clears it on save", %{conn: conn} do
      put_row("provider", "protonvpn")
      put_row("port_forwarding", "true")
      {:ok, _} = Mydia.Config.Loader.reload()

      view = open_modal(conn)
      assert has_element?(view, "#vpn-field-port_forwarding[checked]")

      change(view, %{"provider" => "mullvad"})
      refute has_element?(view, "#vpn-field-port_forwarding")

      submit(view, %{"provider" => "mullvad"})

      refute has_element?(view, "#vpn-modal")
      assert Settings.get_runtime_config().vpn.port_forwarding == false
    end

    test "turning a running VPN off asks first", %{conn: conn} do
      start_supervised!({FakeManager, %VpnConfig{enabled?: true, provider: "mullvad"}})
      put_row("enabled", "true")
      put_row("provider", "mullvad")
      {:ok, _} = Mydia.Config.Loader.reload()
      view = open_modal(conn)

      submit(view, %{"enabled" => "false"})

      assert has_element?(view, "#vpn-confirm-off")
      assert has_element?(view, "#vpn-modal")
      assert %{value: "true"} = Settings.get_config_setting_by_key("vpn.enabled")

      submit(view, %{"enabled" => "false"})

      refute has_element?(view, "#vpn-modal")
      assert %{value: "false"} = Settings.get_config_setting_by_key("vpn.enabled")
    end

    @tag :tmp_dir
    test "missing capabilities show the setup card and lock the toggle", %{
      conn: conn,
      tmp_dir: tmp_dir
    } do
      File.write!(Path.join(tmp_dir, "preflight"), "net_admin=missing\ntun=ok\n")
      start_supervised!({FakeManager, %VpnConfig{gluetun_dir: tmp_dir}})
      view = open_modal(conn)

      card = element(view, "#vpn-setup-card")
      assert render(card) =~ "NET_ADMIN"
      assert render(card) =~ "/dev/net/tun"
      assert render(card) =~ "SYS_ADMIN"
      refute render(card) =~ "src_valid_mark"
      assert has_element?(view, "#vpn-field-enabled[disabled]")
    end

    @tag :tmp_dir
    test "a missing SYS_ADMIN and pasta are listed", %{conn: conn, tmp_dir: tmp_dir} do
      File.write!(Path.join(tmp_dir, "preflight"), "sys_admin=missing\npasta=missing\n")
      start_supervised!({FakeManager, %VpnConfig{gluetun_dir: tmp_dir}})
      view = open_modal(conn)

      assert text(view, "#vpn-setup-card") =~ "SYS_ADMIN"
      assert text(view, "#vpn-setup-card") =~ "pasta"
    end

    @tag :tmp_dir
    test "an unusable vpn-exec and a root Mydia are listed with their fixes", %{
      conn: conn,
      tmp_dir: tmp_dir
    } do
      File.write!(Path.join(tmp_dir, "preflight"), "vpn_exec=missing\nmydia_uid=missing\n")
      start_supervised!({FakeManager, %VpnConfig{gluetun_dir: tmp_dir}})
      view = open_modal(conn)

      assert text(view, "#vpn-setup-card") =~ "no-new-privileges"
      assert text(view, "#vpn-setup-card") =~ "SETFCAP"
      assert text(view, "#vpn-setup-card") =~ "PUID=0"
      assert has_element?(view, "#vpn-field-enabled[disabled]")
    end

    # src_valid_mark is informational: it measures the container's own
    # namespace, not the VPN's.
    @tag :tmp_dir
    test "src_valid_mark=missing alone shows no setup card", %{conn: conn, tmp_dir: tmp_dir} do
      File.write!(Path.join(tmp_dir, "preflight"), "net_admin=ok\nsrc_valid_mark=missing\n")
      start_supervised!({FakeManager, %VpnConfig{gluetun_dir: tmp_dir}})
      view = open_modal(conn)

      refute has_element?(view, "#vpn-setup-card")
    end

    @tag :tmp_dir
    test "with capabilities missing and the VPN on, the toggle stays enabled", %{
      conn: conn,
      tmp_dir: tmp_dir
    } do
      File.write!(Path.join(tmp_dir, "preflight"), "net_admin=missing\ntun=ok\n")

      start_supervised!(
        {FakeManager, %VpnConfig{enabled?: true, provider: "mullvad", gluetun_dir: tmp_dir}}
      )

      put_row("enabled", "true")
      put_row("provider", "mullvad")
      {:ok, _} = Mydia.Config.Loader.reload()
      view = open_modal(conn)

      assert has_element?(view, "#vpn-setup-card")
      assert has_element?(view, "#vpn-field-enabled")
      refute has_element?(view, "#vpn-field-enabled[disabled]")
    end
  end

  describe "vpn_modal/1" do
    defp modal_assigns(overrides) do
      form =
        %{}
        |> Mydia.Vpn.Settings.form_changeset(%Mydia.Config.Schema.Vpn{}, getenv: fn _ -> nil end)
        |> Phoenix.Component.to_form(as: :vpn)

      Map.merge(
        %{
          form: form,
          sources: %{},
          saved_secrets: %{},
          replacing: [],
          typed_secrets: [],
          confirm: nil,
          preflight: :absent,
          env_vpn_names: []
        },
        overrides
      )
    end

    test "an env-sourced field is read-only with an ENV badge" do
      html =
        render_component(
          &VpnFormComponents.vpn_modal/1,
          modal_assigns(%{sources: %{server_countries: :env}})
        )

      doc = LazyHTML.from_fragment(html)
      assert LazyHTML.query(doc, "#vpn-field-server_countries[disabled]") |> Enum.count() == 1
      assert LazyHTML.query(doc, "#vpn-field-server_cities[disabled]") |> Enum.count() == 0

      assert LazyHTML.query(doc, "#vpn-source-server_countries") |> LazyHTML.text() =~ "ENV"
      assert html =~ "MYDIA_VPN_SERVER_COUNTRIES"
    end

    test "lists environment-only VPN variable names, never values" do
      html =
        render_component(
          &VpnFormComponents.vpn_modal/1,
          modal_assigns(%{env_vpn_names: ["MYDIA_VPN_SERVER_NAMES"]})
        )

      list = html |> LazyHTML.from_fragment() |> LazyHTML.query("#vpn-env-names")

      assert Enum.count(list) == 1
      assert LazyHTML.text(list) =~ "MYDIA_VPN_SERVER_NAMES"
      refute LazyHTML.text(list) =~ "="
    end
  end
end
