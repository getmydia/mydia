defmodule MydiaWeb.AdminDownloadClientsLive.BuiltInSettingsTest do
  # Mutates the built-in runtime (persistent_term), the :runtime_config app env
  # on save and registers a process under BuiltIn.Manager's name.
  use MydiaWeb.ConnCase, async: false

  import Phoenix.LiveViewTest

  alias Mydia.Config.Schema.BuiltInTorrent
  alias Mydia.Downloads.BuiltIn
  alias Mydia.Downloads.BuiltIn.{Config, Settings, Status}
  alias Mydia.Test.FakeManager
  alias Mydia.Vpn.Config, as: VpnConfig
  alias MydiaWeb.AdminDownloadClientsLive.BuiltInFormComponents

  @moduletag :capture_log

  setup %{conn: conn} do
    unique_id = System.unique_integer([:positive])

    {:ok, user} =
      Mydia.Accounts.create_user(%{
        email: "admin_#{unique_id}@example.com",
        username: "admin_#{unique_id}",
        password_hash: "$2b$12$test",
        role: "admin"
      })

    {:ok, token, _} = Mydia.Auth.Guardian.encode_and_sign(user)

    conn =
      conn
      |> init_test_session(%{})
      |> put_session(:guardian_default_token, token)
      |> put_req_header("authorization", "Bearer #{token}")

    start_supervised!(Mydia.Indexers.Health)
    start_supervised!({Status, name: Status})

    previous = Application.get_env(:mydia, :runtime_config)

    on_exit(fn ->
      BuiltIn.clear_runtime()

      if previous,
        do: Application.put_env(:mydia, :runtime_config, previous),
        else: Application.delete_env(:mydia, :runtime_config)
    end)

    %{conn: conn}
  end

  defp run_built_in(config) do
    BuiltIn.put_runtime(%BuiltIn.Runtime{
      api_port: 3030,
      credentials: {"mydia", "x"},
      config: config
    })
  end

  defp open_settings(conn) do
    {:ok, view, _html} = live(conn, ~p"/admin/clients")
    render_click(element(view, "#built-in-configure"))
    assert has_element?(view, "#built-in-settings-modal")
    view
  end

  describe "panel" do
    test "an off client still renders, with its reason and an Enable action", %{conn: conn} do
      BuiltIn.clear_runtime()
      {:ok, view, _html} = live(conn, ~p"/admin/clients")

      assert has_element?(view, "#built-in-torrent")
      assert has_element?(view, "#built-in-off-reason", "another download client is configured")
      assert has_element?(view, "#built-in-enable")
      assert has_element?(view, "#built-in-configure")
    end

    test "automatic off because rqbit is missing says so", %{conn: conn} do
      BuiltIn.clear_runtime()
      start_supervised!({FakeManager, %Config{enabled?: false, rqbit_missing?: true}})
      {:ok, view, _html} = live(conn, ~p"/admin/clients")

      assert has_element?(view, "#built-in-off-reason", "rqbit is not installed")
      refute has_element?(view, "#built-in-off-reason", "another download client")
    end

    test "a tunneled client with a port below 1024 says why it is off", %{conn: conn} do
      BuiltIn.clear_runtime()
      config = %Config{enabled?: false, warnings: [{:tunneled_low_port, 443, 3030}]}
      start_supervised!({FakeManager, config})
      {:ok, view, _html} = live(conn, ~p"/admin/clients")

      assert has_element?(view, "#built-in-off-reason", "must be 1024 or higher")
    end

    test "a client whose tree failed to start says so", %{conn: conn} do
      BuiltIn.clear_runtime()
      config = %Config{enabled?: true, warnings: [{:start_failed, :eaddrinuse}]}
      start_supervised!({FakeManager, config})
      {:ok, view, _html} = live(conn, ~p"/admin/clients")

      assert has_element?(view, "#built-in-off-reason", "failed to start")
      assert has_element?(view, "#built-in-off-reason", "eaddrinuse")
    end

    test "a running client offers Configure and no Enable", %{conn: conn} do
      run_built_in(%Config{enabled?: true})
      {:ok, view, _html} = live(conn, ~p"/admin/clients")

      assert has_element?(view, "#built-in-configure")
      refute has_element?(view, "#built-in-enable")
      refute has_element?(view, "#built-in-off-reason")
    end

    test "the panel shows the running client's priority", %{conn: conn} do
      run_built_in(%Config{enabled?: true, priority: 1})
      {:ok, view, _html} = live(conn, ~p"/admin/clients")

      assert has_element?(view, "#built-in-priority", "Priority 1")
    end
  end

  describe "settings modal" do
    test "opens and closes, with no VPN fields or sections", %{conn: conn} do
      view = open_settings(conn)

      assert has_element?(view, "#built-in-settings-form")
      assert has_element?(view, "#built-in-section-torrent")
      refute has_element?(view, "#built-in-sections")
      refute has_element?(view, "#built-in-section-vpn")
      refute has_element?(view, "[id^=built-in-field-vpn_]")

      render_click(element(view, "#built-in-settings-modal-close"))
      refute has_element?(view, "#built-in-settings-modal")
    end

    test "the through-VPN toggle is hidden while the VPN is not configured", %{conn: conn} do
      view = open_settings(conn)

      refute has_element?(view, "#built-in-through-vpn")
    end

    test "with the VPN configured the toggle shows, links to the VPN row and saves", %{
      conn: conn
    } do
      start_supervised!({FakeManager, %VpnConfig{enabled?: true, provider: "mullvad"}})
      view = open_settings(conn)

      assert has_element?(view, "#built-in-through-vpn[checked]")
      assert has_element?(view, "#built-in-vpn-link[href='/admin/settings#vpn-settings-row']")

      render_submit(element(view, "#built-in-settings-form"), %{
        "built_in" => %{"through_vpn" => "false"}
      })

      refute has_element?(view, "#built-in-settings-modal")

      assert %{value: "false"} =
               Mydia.Settings.get_config_setting_by_key("built_in_torrent.through_vpn")
    end

    test "stopping torrent routing through a running VPN asks first", %{conn: conn} do
      start_supervised!({FakeManager, %VpnConfig{enabled?: true, provider: "mullvad"}})
      run_built_in(%Config{enabled?: true, tunnel?: true, vpn_interface: "tun0"})
      view = open_settings(conn)

      # `enabled` explicit: "automatic" depends on rqbit being on the PATH.
      params = %{"built_in" => %{"enabled" => "true", "through_vpn" => "false"}}
      render_submit(element(view, "#built-in-settings-form"), params)

      assert has_element?(view, "#built-in-confirm-through-vpn-off")
      refute has_element?(view, "#built-in-confirm-disable")
      assert has_element?(view, "#built-in-settings-modal")
      assert Mydia.Settings.get_config_setting_by_key("built_in_torrent.through_vpn") == nil

      render_submit(element(view, "#built-in-settings-form"), params)

      refute has_element?(view, "#built-in-settings-modal")

      assert %{value: "false"} =
               Mydia.Settings.get_config_setting_by_key("built_in_torrent.through_vpn")
    end

    test "turning the client off with active downloads asks first", %{conn: conn} do
      run_built_in(%Config{enabled?: true})
      insert(:download, download_client: BuiltIn.name())
      view = open_settings(conn)

      render_submit(element(view, "#built-in-settings-form"), %{
        "built_in" => %{"enabled" => "false"}
      })

      assert has_element?(view, "#built-in-confirm-disable", "1 download")
      assert has_element?(view, "#built-in-settings-modal")
      assert Mydia.Settings.get_config_setting_by_key("built_in_torrent.enabled") == nil

      render_submit(element(view, "#built-in-settings-form"), %{
        "built_in" => %{"enabled" => "false"}
      })

      refute has_element?(view, "#built-in-settings-modal")

      assert %{value: "false"} =
               Mydia.Settings.get_config_setting_by_key("built_in_torrent.enabled")
    end

    test "the free space field is on the form and saves zero", %{conn: conn} do
      run_built_in(%Config{enabled?: true})
      view = open_settings(conn)

      assert has_element?(view, "#built-in-field-min_free_space_gb[type=number]")

      render_submit(element(view, "#built-in-settings-form"), %{
        "built_in" => %{"min_free_space_gb" => "0"}
      })

      assert %{value: "0"} =
               Mydia.Settings.get_config_setting_by_key("built_in_torrent.min_free_space_gb")
    end

    test "switching to automatic when that resolves off asks like off", %{conn: conn} do
      # Another torrent client is configured, so automatic resolves off.
      create_test_download_client()
      run_built_in(%Config{enabled?: true})
      insert(:download, download_client: BuiltIn.name())
      view = open_settings(conn)

      render_submit(element(view, "#built-in-settings-form"), %{
        "built_in" => %{"enabled" => "automatic"}
      })

      assert has_element?(view, "#built-in-confirm-disable", "1 download")
      assert has_element?(view, "#built-in-settings-modal")
    end

    # Issue #1436: each keypress in State path or API port re-rendered the
    # form without `open`, folding the section shut under the cursor.
    test "the Advanced section keeps the browser's open state across re-renders", %{
      conn: conn
    } do
      view = open_settings(conn)

      assert has_element?(view, "details#built-in-advanced[phx-mounted*='ignore_attrs']")
      assert has_element?(view, "#built-in-advanced[phx-mounted*='open']")

      view |> element("#built-in-settings-form") |> render_change(%{"state_path" => "/tmp/x"})

      assert has_element?(view, "#built-in-advanced[phx-mounted*='ignore_attrs']")
    end

    test "the download path explains what a change affects; Cancel has an id", %{conn: conn} do
      view = open_settings(conn)

      assert has_element?(
               view,
               "#built-in-section-torrent",
               "Torrents already in the session finish in their original folder"
             )

      render_click(element(view, "#built-in-settings-cancel"))
      refute has_element?(view, "#built-in-settings-modal")
    end

    # The dev shell sets MYDIA_TORRENT_PORT and the paths, which locks those
    # fields, so these tests use VPN fields no environment sets.
    test "a save closes the modal and flashes", %{conn: conn} do
      view = open_settings(conn)

      render_submit(element(view, "#built-in-settings-form"), %{
        "built_in" => %{"seed_time" => "45"}
      })

      refute has_element?(view, "#built-in-settings-modal")
      assert render(view) =~ "Built-in torrent client settings saved"

      assert %{value: "45"} =
               Mydia.Settings.get_config_setting_by_key("built_in_torrent.seed_time")
    end

    test "an invalid save keeps the modal open with the error", %{conn: conn} do
      view = open_settings(conn)

      render_submit(element(view, "#built-in-settings-form"), %{
        "built_in" => %{"seed_ratio" => "-1", "seed_time" => "45"}
      })

      assert has_element?(view, "#built-in-settings-modal")
      assert Mydia.Settings.get_config_setting_by_key("built_in_torrent.seed_time") == nil
    end

    test "the seeding and speed limit fields render", %{conn: conn} do
      view = open_settings(conn)

      assert has_element?(view, "#built-in-field-seed_ratio")
      assert has_element?(view, "#built-in-field-seed_time")
      assert has_element?(view, "#built-in-seed_goal_action-remove")
      assert has_element?(view, "#built-in-field-download_limit_kib")
      assert has_element?(view, "#built-in-field-upload_limit_kib")
      refute has_element?(view, "#built-in-speed-limits")
    end

    test "saving a seed target and action stores the rows", %{conn: conn} do
      view = open_settings(conn)

      render_submit(element(view, "#built-in-settings-form"), %{
        "built_in" => %{"seed_ratio" => "1.5", "seed_goal_action" => "remove"}
      })

      refute has_element?(view, "#built-in-settings-modal")

      assert %{value: "1.5"} =
               Mydia.Settings.get_config_setting_by_key("built_in_torrent.seed_ratio")

      assert %{value: "remove"} =
               Mydia.Settings.get_config_setting_by_key("built_in_torrent.seed_goal_action")
    end

    # Issue #1422: the click handler dropped every key but `enabled` and
    # `vpn_type`, so the Remove segment re-rendered as Pause.
    test "clicking Remove on the seed goal action selects and saves it", %{conn: conn} do
      view = open_settings(conn)

      render_click(element(view, "#built-in-seed_goal_action-remove"))

      assert has_element?(view, ~s(#built-in-seed_goal_action-remove[aria-pressed="true"]))
      assert has_element?(view, ~s(input[name="built_in[seed_goal_action]"][value="remove"]))

      render_submit(element(view, "#built-in-settings-form"), %{"built_in" => %{}})

      assert %{value: "remove"} =
               Mydia.Settings.get_config_setting_by_key("built_in_torrent.seed_goal_action")
    end

    test "the priority field saves", %{conn: conn} do
      view = open_settings(conn)
      assert has_element?(view, "#built-in-field-priority")

      render_submit(element(view, "#built-in-settings-form"), %{
        "built_in" => %{"priority" => "1"}
      })

      assert %{value: "1"} =
               Mydia.Settings.get_config_setting_by_key("built_in_torrent.priority")
    end

    test "a negative seed ratio shows an error and saves nothing", %{conn: conn} do
      view = open_settings(conn)

      render_submit(element(view, "#built-in-settings-form"), %{
        "built_in" => %{"seed_ratio" => "-1"}
      })

      assert has_element?(view, "#built-in-settings-modal")
      assert has_element?(view, "#built-in-seeding", "must be greater than or equal to 0")
      assert Mydia.Settings.get_config_setting_by_key("built_in_torrent.seed_ratio") == nil
    end

    test "the state path field explains that a new path starts a new session", %{conn: conn} do
      view = open_settings(conn)
      assert has_element?(view, "#built-in-hint-state_path")
    end
  end

  describe "enable" do
    test "Enable saves enabled = true", %{conn: conn} do
      BuiltIn.clear_runtime()
      {:ok, view, _html} = live(conn, ~p"/admin/clients")

      render_click(element(view, "#built-in-enable"))

      assert %{value: "true"} =
               Mydia.Settings.get_config_setting_by_key("built_in_torrent.enabled")
    end
  end

  describe "built_in_settings_modal/1" do
    defp modal_assigns(overrides) do
      form =
        %{}
        |> Settings.form_changeset(%BuiltInTorrent{}, getenv: fn _ -> nil end)
        |> Phoenix.Component.to_form(as: :built_in)

      Map.merge(
        %{
          form: form,
          sources: %{},
          confirm: nil,
          vpn?: false
        },
        overrides
      )
    end

    test "an env-sourced field is disabled with an ENV badge" do
      html =
        render_component(
          &BuiltInFormComponents.built_in_settings_modal/1,
          modal_assigns(%{sources: %{download_path: :env}})
        )

      doc = LazyHTML.from_fragment(html)
      assert LazyHTML.query(doc, "#built-in-field-download_path[disabled]") |> Enum.count() == 1

      badge = LazyHTML.query(doc, "#built-in-source-download_path") |> LazyHTML.text()
      assert badge =~ "ENV"
      assert html =~ "MYDIA_TORRENT_DOWNLOAD_PATH"

      assert LazyHTML.query(doc, "#built-in-field-listen_port[disabled]") |> Enum.count() == 0
    end

    test "an env-sourced seed goal action shows no choice" do
      html =
        render_component(
          &BuiltInFormComponents.built_in_settings_modal/1,
          modal_assigns(%{sources: %{seed_goal_action: :env}})
        )

      doc = LazyHTML.from_fragment(html)
      assert LazyHTML.query(doc, "#built-in-seed_goal_action") |> Enum.count() == 0
      assert html =~ "MYDIA_TORRENT_SEED_GOAL_ACTION"
    end

    test "the torrent section has rate limit fields, read-only when set from env" do
      html =
        render_component(
          &BuiltInFormComponents.built_in_settings_modal/1,
          modal_assigns(%{sources: %{upload_limit_kib: :env}})
        )

      doc = LazyHTML.from_fragment(html)

      assert LazyHTML.query(doc, "#built-in-section-torrent #built-in-field-download_limit_kib")
             |> Enum.count() == 1

      assert LazyHTML.query(doc, "#built-in-field-download_limit_kib[disabled]") |> Enum.count() ==
               0

      assert LazyHTML.query(doc, "#built-in-field-upload_limit_kib[disabled]") |> Enum.count() ==
               1

      assert html =~ "MYDIA_TORRENT_UPLOAD_LIMIT"
    end
  end
end
