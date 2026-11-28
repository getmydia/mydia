defmodule MydiaWeb.AdminSettingsLive.ProxyTest do
  # The proxy config is global (persistent_term) and these tests rewrite the
  # cached runtime config and the relay URL, so they cannot run async.
  use MydiaWeb.ConnCase, async: false

  import Phoenix.LiveViewTest
  import Mydia.AccountsFixtures

  alias Mydia.Config.Schema.Proxy, as: ProxyConfig
  alias Mydia.Net.Proxy
  alias Mydia.Settings
  alias Mydia.Test.ConnectProxy
  alias MydiaWeb.AdminSettingsLive.ProxyComponents
  alias MydiaWeb.AdminSettingsLive.ProxySettings

  defp getenv(env), do: fn name -> Map.get(env, name) end

  defp use_proxy(url, env \\ %{}) do
    {:ok, config} = Proxy.effective(%ProxyConfig{url: url}, getenv(env))
    Proxy.put_config(config)
    config
  end

  defp use_standard_fallback(url) do
    {:ok, config} = Proxy.effective(nil, getenv(%{"HTTP_PROXY" => url}))
    Proxy.put_config(config)
    config
  end

  defp text(view, selector) do
    view |> element(selector) |> render() |> LazyHTML.from_fragment() |> LazyHTML.text()
  end

  setup %{conn: conn} do
    previous_proxy = Proxy.current()
    runtime = Application.get_env(:mydia, :runtime_config)
    relay = Application.get_env(:mydia, :metadata_relay_url)

    on_exit(fn ->
      Proxy.put_config(previous_proxy)

      if runtime,
        do: Application.put_env(:mydia, :runtime_config, runtime),
        else: Application.delete_env(:mydia, :runtime_config)

      if relay,
        do: Application.put_env(:mydia, :metadata_relay_url, relay),
        else: Application.delete_env(:mydia, :metadata_relay_url)
    end)

    Proxy.put_config(nil)
    %{conn: log_in_user(conn, admin_user_fixture())}
  end

  describe "proxy row" do
    test "masks the password everywhere it shows the URL", %{conn: conn} do
      use_proxy("http://u:secret@p:1")
      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      assert text(view, "#proxy-url-value") =~ "http://u:****@p:1"
      refute render(view) =~ "secret"

      view |> element("#proxy-edit") |> render_click()
      assert has_element?(view, "#proxy-modal #proxy-form")
      refute render(view) =~ "secret"
    end

    test "labels a standard-variable fallback", %{conn: conn} do
      use_standard_fallback("http://fallback.test:3128")
      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      assert text(view, "#proxy-source") =~ "HTTP_PROXY env"
    end

    test "says when a standard variable is set but unusable", %{conn: conn} do
      ExUnit.CaptureLog.capture_log(fn ->
        Proxy.refresh(
          %Mydia.Config.Schema{proxy: %ProxyConfig{}},
          getenv(%{"HTTPS_PROXY" => "socks5://u:secret@p:1080"})
        )
      end)

      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      assert has_element?(view, "#proxy-url-value.text-warning")

      assert text(view, "#proxy-url-value") =~
               "HTTPS_PROXY is set but unusable: socks5 is not supported. Requests go direct."

      assert text(view, "#proxy-source") =~ "HTTP_PROXY env"
      refute render(view) =~ "secret"
    end
  end

  describe "editing" do
    test "saving writes the DB overlay and outranks the standard fallback", %{conn: conn} do
      use_standard_fallback("http://fallback.test:3128")
      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      view |> element("#proxy-edit") |> render_click()

      view
      |> form("#proxy-form", proxy: %{url: "http://p:3128"})
      |> render_submit()

      setting = Settings.get_config_setting_by_key("proxy.url")
      assert setting.value == "http://p:3128"
      assert setting.category == :proxy
      assert Proxy.current().endpoint == "p:3128"

      refute has_element?(view, "#proxy-modal")
      assert text(view, "#proxy-source") =~ "DB"
    end

    test "rejects a SOCKS URL with the schema's message and writes nothing", %{conn: conn} do
      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      view |> element("#proxy-edit") |> render_click()

      view
      |> form("#proxy-form", proxy: %{url: "socks5://p:1"})
      |> render_submit()

      assert text(view, "#proxy-form") =~ "must be an http:// or https:// proxy URL with a host"
      assert Settings.get_config_setting_by_key("proxy.url") == nil
    end

    test "keeps the stored password when the masked URL is saved with a new host" do
      user = admin_user_fixture()

      {:ok, _} =
        Settings.upsert_config_setting(%{
          key: "proxy.url",
          value: "http://u:secret@old.test:1",
          category: :proxy
        })

      {:ok, _} = Mydia.Config.Loader.reload()

      assert {:ok, ["proxy.url"]} =
               ProxySettings.save(%{"url" => "http://u:****@new.test:2"}, user.id, getenv(%{}))

      assert Settings.get_config_setting_by_key("proxy.url").value ==
               "http://u:secret@new.test:2"
    end

    test "an unchanged masked URL writes nothing", %{conn: conn} do
      use_proxy("http://u:secret@p:1")
      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      view |> element("#proxy-edit") |> render_click()
      view |> form("#proxy-form") |> render_submit()

      assert Settings.get_config_setting_by_key("proxy.url") == nil
      assert Settings.get_config_setting_by_key("proxy.bypass") == nil
    end

    test "a MYDIA_PROXY_URL value is reported as env and renders read-only" do
      settings = ProxySettings.current(getenv(%{"MYDIA_PROXY_URL" => "http://env.test:1"}))
      assert settings.url_source == :env

      html =
        render_component(&ProxyComponents.proxy_modal/1,
          form: Phoenix.Component.to_form(ProxySettings.changeset(%{}), as: :proxy),
          settings: settings
        )

      doc = LazyHTML.from_fragment(html)
      assert LazyHTML.query(doc, "#proxy-form input[name='proxy[url]'][disabled]") |> Enum.any?()

      refute LazyHTML.query(doc, "#proxy-form input[name='proxy[bypass]'][disabled]")
             |> Enum.any?()
    end
  end

  describe "fallback and masked-password edits" do
    defp store_url(url) do
      {:ok, _} =
        Settings.upsert_config_setting(%{key: "proxy.url", value: url, category: :proxy})

      {:ok, _} = Mydia.Config.Loader.reload()
    end

    defp edit_and_submit(view, url) do
      view |> element("#proxy-edit") |> render_click()
      view |> form("#proxy-form", proxy: %{url: url}) |> render_submit()
    end

    test "a cleared URL that falls back to HTTP_PROXY reads HTTP_PROXY env, not DB", %{
      conn: conn
    } do
      use_standard_fallback("http://fallback.test:3128")
      {:ok, view, _html} = live(conn, ~p"/admin/settings")
      edit_and_submit(view, "")

      assert Settings.get_config_setting_by_key("proxy.url").value in ["", nil]

      # The reload above resolved against the real environment; put the
      # injected fallback back, as it would be when HTTP_PROXY is set.
      use_standard_fallback("http://fallback.test:3128")
      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      assert text(view, "#proxy-source") =~ "HTTP_PROXY env"
      refute text(view, "#proxy-source") =~ "DB"
    end

    test "a new user name with the masked password is refused", %{conn: conn} do
      store_url("http://u:secret@old.test:1")
      {:ok, view, _html} = live(conn, ~p"/admin/settings")
      edit_and_submit(view, "http://v:****@old.test:1")

      assert text(view, "#proxy-form") =~ "enter the password for the new user"
      assert Settings.get_config_setting_by_key("proxy.url").value == "http://u:secret@old.test:1"
      refute render(view) =~ "secret"
    end

    test "save/3 refuses a mask it cannot restore" do
      store_url("http://u:secret@old.test:1")

      assert {:error, %Ecto.Changeset{} = changeset} =
               ProxySettings.save(%{"url" => "http://v:****@old.test:1"}, nil, getenv(%{}))

      assert {"enter the password for the new user", _} = changeset.errors[:url]
    end

    test "under the VPN target, the mask restores the password of the URL the modal shows" do
      # The VPN target's proxy says :config, but the URL the modal shows comes
      # from HTTPS_PROXY, so that is where the masked password lives.
      env = %{"HTTPS_PROXY" => "http://u:secret@old.test:1"}

      {:ok, config} =
        Proxy.effective(
          %Mydia.Config.Schema{
            proxy: %ProxyConfig{target: :vpn},
            vpn: %Mydia.Config.Schema.Vpn{enabled: true}
          },
          getenv(env)
        )

      Proxy.put_config(config)
      assert ProxySettings.current(getenv(env)).url == "http://u:****@old.test:1"

      assert {:ok, ["proxy.url"]} =
               ProxySettings.save(%{"url" => "http://u:****@new.test:2"}, nil, getenv(env))

      assert Settings.get_config_setting_by_key("proxy.url").value ==
               "http://u:secret@new.test:2"
    end

    test "a password-less URL round-trips through the modal", %{conn: conn} do
      store_url("http://u@old.test:1")
      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      assert text(view, "#proxy-url-value") =~ "http://u@old.test:1"
      refute render(view) =~ "****"

      edit_and_submit(view, "http://u@new.test:2")
      assert Settings.get_config_setting_by_key("proxy.url").value == "http://u@new.test:2"
    end

    test "a mask over a password-less stored URL is refused, not saved as the password" do
      store_url("http://u@old.test:1")

      assert {:error, %Ecto.Changeset{}} =
               ProxySettings.save(%{"url" => "http://u:****@new.test:2"}, nil, getenv(%{}))

      assert Settings.get_config_setting_by_key("proxy.url").value == "http://u@old.test:1"
    end
  end

  describe "Test proxy" do
    test "is disabled when no proxy is configured", %{conn: conn} do
      {:ok, view, _html} = live(conn, ~p"/admin/settings")
      assert has_element?(view, "#proxy-test[disabled]")
    end

    test "reports the relay's status through the proxy", %{conn: conn} do
      bypass = Bypass.open()
      Bypass.expect_once(bypass, "GET", "/health", &Plug.Conn.resp(&1, 200, "ok"))
      {:ok, proxy} = ConnectProxy.start(respond: :forward)
      use_proxy("http://127.0.0.1:#{proxy.port}")

      Application.put_env(
        :mydia,
        :metadata_relay_url,
        "http://tracker.example.test:#{bypass.port}"
      )

      {:ok, view, _html} = live(conn, ~p"/admin/settings")
      view |> element("#proxy-test") |> render_click()
      render_async(view)

      assert text(view, "#proxy-test-result") =~ "200"
    end

    # A relay that accepts one request, tells the test, and answers 200 only
    # once released. Raw TCP rather than Bypass: cancelling the test closes the
    # connection mid-request, which Bypass would report as a handler crash.
    defp held_relay do
      test_pid = self()
      {:ok, listen} = :gen_tcp.listen(0, [:binary, active: false, ip: {127, 0, 0, 1}])
      {:ok, port} = :inet.port(listen)

      start_supervised!(
        {Task,
         fn ->
           {:ok, socket} = :gen_tcp.accept(listen)
           {:ok, _request} = :gen_tcp.recv(socket, 0, 5_000)
           send(test_pid, {:relay_waiting, self()})

           receive do
             :release ->
               :gen_tcp.send(socket, "HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok")
           end
         end},
        id: make_ref()
      )

      port
    end

    # The relay holds the test's answer until the proxy has been re-saved. A
    # test still running for the old proxy must not report afterwards.
    test "saving the proxy drops a test still running for the old one", %{conn: conn} do
      relay_port = held_relay()
      {:ok, proxy} = ConnectProxy.start(respond: :forward)
      use_proxy("http://127.0.0.1:#{proxy.port}")

      Application.put_env(
        :mydia,
        :metadata_relay_url,
        "http://tracker.example.test:#{relay_port}"
      )

      {:ok, view, _html} = live(conn, ~p"/admin/settings")
      view |> element("#proxy-test") |> render_click()
      assert_receive {:relay_waiting, relay}, 2_000

      view |> element("#proxy-edit") |> render_click()
      view |> form("#proxy-form", proxy: %{url: "http://p:3128"}) |> render_submit()

      send(relay, :release)
      render_async(view, 1_000)

      refute has_element?(view, "#proxy-test-result")
    end

    test "reports a proxy that wants credentials", %{conn: conn} do
      {:ok, proxy} = ConnectProxy.start(respond: {:status, 407})
      use_proxy("http://127.0.0.1:#{proxy.port}")
      Application.put_env(:mydia, :metadata_relay_url, "https://tracker.example.test")

      {:ok, view, _html} = live(conn, ~p"/admin/settings")
      view |> element("#proxy-test") |> render_click()
      render_async(view)

      assert text(view, "#proxy-test-result") =~ "requires authentication"
    end
  end

  describe "target and categories" do
    defp vpn_runtime(enabled?) do
      config = Mydia.Settings.get_runtime_config()

      Application.put_env(:mydia, :runtime_config, %{
        config
        | vpn: %{config.vpn | enabled: enabled?}
      })
    end

    defp target_options(view) do
      view
      |> element("#proxy-target-select")
      |> render()
      |> LazyHTML.from_fragment()
      |> LazyHTML.query("option")
      |> Enum.map(&(&1 |> LazyHTML.attribute("value") |> hd()))
    end

    test "the Built-in VPN option appears only when the VPN is configured", %{conn: conn} do
      vpn_runtime(false)
      {:ok, view, _html} = live(conn, ~p"/admin/settings")
      view |> element("#proxy-edit") |> render_click()
      assert target_options(view) == ["url"]

      vpn_runtime(true)
      {:ok, view, _html} = live(conn, ~p"/admin/settings")
      view |> element("#proxy-edit") |> render_click()
      assert target_options(view) == ["url", "vpn"]
    end

    test "saving the VPN target and the categories stores the rows", %{conn: conn} do
      vpn_runtime(true)
      {:ok, view, _html} = live(conn, ~p"/admin/settings")
      view |> element("#proxy-edit") |> render_click()

      assert has_element?(view, "#proxy-category-indexers[checked]")

      view
      |> form("#proxy-form",
        proxy: %{target: "vpn", indexers: "false", metadata: "true", other: "false"}
      )
      |> render_submit()

      refute has_element?(view, "#proxy-modal")
      assert Settings.get_config_setting_by_key("proxy.target").value == "vpn"
      assert Settings.get_config_setting_by_key("proxy.indexers").value == "false"
      assert Settings.get_config_setting_by_key("proxy.metadata") == nil
      assert Settings.get_config_setting_by_key("proxy.other").value == "false"
      assert Settings.get_config_setting_by_key("proxy.target").category == :proxy
    end

    test "a saved VPN target without a VPN stays selected and shows the error", %{conn: conn} do
      vpn_runtime(false)

      {:ok, _} =
        Settings.upsert_config_setting(%{key: "proxy.target", value: "vpn", category: :proxy})

      {:ok, _} = Mydia.Config.Loader.reload()
      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      assert text(view, "#proxy-url-value") =~ "Built-in VPN"
      assert text(view, "#proxy-target-error") =~ "the built-in VPN is not configured"

      view |> element("#proxy-edit") |> render_click()
      assert target_options(view) == ["url", "vpn"]
      assert has_element?(view, ~s(#proxy-target-select option[value="vpn"][selected]))

      view |> form("#proxy-form", proxy: %{target: "url"}) |> render_submit()
      assert Settings.get_config_setting_by_key("proxy.target").value == "url"
    end

    test "the modal keeps the URL while the target is the VPN", %{conn: conn} do
      {:ok, _} =
        Settings.upsert_config_setting(%{
          key: "proxy.url",
          value: "http://p:3128",
          category: :proxy
        })

      {:ok, _} =
        Settings.upsert_config_setting(%{key: "proxy.target", value: "vpn", category: :proxy})

      {:ok, _} = Mydia.Config.Loader.reload()
      {:ok, view, _html} = live(conn, ~p"/admin/settings")
      view |> element("#proxy-edit") |> render_click()

      assert has_element?(view, ~s(#proxy-form input[name="proxy[url]"][value="http://p:3128"]))
    end

    test "an env-set target and category are read-only" do
      settings =
        ProxySettings.current(
          getenv(%{"MYDIA_PROXY_TARGET" => "url", "MYDIA_PROXY_METADATA" => "false"})
        )

      assert settings.target_source == :env
      assert settings.category_sources.metadata == :env

      html =
        render_component(&ProxyComponents.proxy_modal/1,
          form: Phoenix.Component.to_form(ProxySettings.changeset(%{}), as: :proxy),
          settings: settings
        )

      doc = LazyHTML.from_fragment(html)
      assert LazyHTML.query(doc, "#proxy-target-select[disabled]") |> Enum.any?()
      assert LazyHTML.query(doc, "#proxy-category-metadata[disabled]") |> Enum.any?()
      refute LazyHTML.query(doc, "#proxy-category-indexers[disabled]") |> Enum.any?()
    end

    test "Test proxy refuses the VPN target without a VPN instead of going direct", %{conn: conn} do
      vpn_runtime(false)

      {:ok, config} =
        Proxy.effective(
          %Mydia.Config.Schema{
            proxy: %ProxyConfig{target: :vpn},
            vpn: %Mydia.Config.Schema.Vpn{}
          },
          getenv(%{})
        )

      Proxy.put_config(config)
      {:ok, view, _html} = live(conn, ~p"/admin/settings")

      view |> element("#proxy-test") |> render_click()
      render_async(view)

      assert text(view, "#proxy-test-result") =~ "not configured"
    end

    defp vpn_target_ready_page(conn, leak_proxy) do
      vpn_runtime(true)

      {:ok, _} =
        Settings.upsert_config_setting(%{key: "proxy.target", value: "vpn", category: :proxy})

      {:ok, _} = Mydia.Config.Loader.reload()
      vpn_runtime(true)
      start_supervised!({Mydia.Test.FakeManager, %Mydia.Vpn.Config{enabled?: true}})
      start_supervised!({Mydia.Vpn.Status, name: Mydia.Vpn.Status})

      Mydia.Vpn.Status.merge(%{
        vpn: {:up, %{provider: "mullvad", public_ip: "203.0.113.7", tunnel_ip: "10.0.0.2"}},
        leak: %{torrent: :ok, proxy: leak_proxy}
      })

      live(conn, ~p"/admin/settings")
    end

    test "the VPN target shows the paused line while the tunnel is down, live", %{conn: conn} do
      {:ok, view, _html} = vpn_target_ready_page(conn, :ok)
      refute has_element?(view, "#proxy-vpn-paused")

      Mydia.Vpn.Status.merge(%{vpn: {:down, :vpn_down}})
      _ = render(view)

      assert text(view, "#proxy-vpn-paused") =~ "paused until it reconnects"
      assert text(view, "#proxy-vpn-paused") =~ "the VPN tunnel is down"
      refute text(view, "#proxy-vpn-paused") =~ ~r/torrent/i

      Mydia.Vpn.Status.merge(%{
        vpn: {:up, %{provider: "mullvad", public_ip: "203.0.113.7", tunnel_ip: "10.0.0.2"}}
      })

      _ = render(view)
      refute has_element?(view, "#proxy-vpn-paused")
    end

    test "a failed proxy leak check shows the paused line with its reason", %{conn: conn} do
      {:ok, view, _html} = vpn_target_ready_page(conn, {:error, :proxy_leak_detected})

      assert text(view, "#proxy-vpn-paused") =~ "the proxy leak check failed"
      refute text(view, "#proxy-vpn-paused") =~ ~r/torrent/i
    end
  end
end
