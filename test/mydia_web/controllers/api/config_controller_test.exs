defmodule MydiaWeb.Api.ConfigControllerTest do
  # Not async: the cardigann.engine tests replace the application's
  # EngineSwitcher and set CARDIGANN_ENGINE, both global.
  use MydiaWeb.ConnCase, async: false

  setup do
    {_admin, token} = MydiaWeb.AuthHelpers.create_user_and_token(%{role: "admin"})
    {:ok, token: token}
  end

  describe "PUT /api/v1/config/:key" do
    test "accepts a value with no description", %{conn: conn, token: token} do
      conn =
        conn
        |> put_req_header("authorization", "Bearer #{token}")
        |> put("/api/v1/config/media.auto_search_on_add", %{"value" => "false"})

      assert json_response(conn, 200)
    end

    # A stored "admin" would fail the merged config and take every other
    # database-backed setting down with it, so it never reaches the table.
    test "refuses admin as the default SSO role", %{conn: conn, token: token} do
      conn =
        conn
        |> put_req_header("authorization", "Bearer #{token}")
        |> put("/api/v1/config/auth.oidc_default_role", %{"value" => "admin"})

      assert json_response(conn, 422)
      refute Mydia.Settings.get_config_setting_by_key("auth.oidc_default_role")
    end

    # The row's category is what the admin settings page groups by, and the
    # admin toggle and the migration both file this key under remote_access.
    test "files a new remote_access.enabled row under remote_access", %{conn: conn, token: token} do
      conn =
        conn
        |> put_req_header("authorization", "Bearer #{token}")
        |> put("/api/v1/config/remote_access.enabled", %{"value" => "false"})

      assert json_response(conn, 200)

      assert %{value: "false", category: :remote_access} =
               Mydia.Settings.get_config_setting_by_key("remote_access.enabled")
    end
  end

  describe "built-in VPN secrets" do
    @password "hunter2-openvpn-secret"
    @private_key "wg-private-key-secret-value"

    setup %{conn: conn, token: token} do
      # Loader.reload/0 below puts these secrets into the global
      # :runtime_config, which the sandbox rollback does not undo.
      previous = Application.fetch_env(:mydia, :runtime_config)

      on_exit(fn ->
        case previous do
          {:ok, config} -> Application.put_env(:mydia, :runtime_config, config)
          :error -> Application.delete_env(:mydia, :runtime_config)
        end
      end)

      {:ok, _} =
        Mydia.Settings.create_config_setting(%{
          key: "vpn.openvpn_password",
          value: @password,
          category: :vpn
        })

      {:ok, _} =
        Mydia.Settings.create_config_setting(%{
          key: "vpn.wireguard_private_key",
          value: @private_key,
          category: :vpn
        })

      {:ok, _} = Mydia.Config.Loader.reload()
      {:ok, conn: put_req_header(conn, "authorization", "Bearer #{token}")}
    end

    test "index never includes a set secret value", %{conn: conn} do
      body = conn |> get("/api/v1/config") |> response(200)
      refute body =~ @password
      refute body =~ @private_key

      %{"data" => data} = Jason.decode!(body)
      row = Enum.find(data, &(&1["key"] == "vpn.openvpn_password"))
      assert row["value"] == nil
      assert row["secret"] == true
      assert row["set"] == true
    end

    test "show never includes a set secret value", %{conn: conn} do
      for {key, secret} <- [
            {"vpn.openvpn_password", @password},
            {"vpn.wireguard_private_key", @private_key}
          ] do
        body = conn |> get("/api/v1/config/#{key}") |> response(200)
        refute body =~ secret

        assert %{"data" => %{"value" => nil, "secret" => true, "set" => true}} =
                 Jason.decode!(body)
      end
    end

    test "update and delete do not echo the secret", %{conn: conn} do
      key = "vpn.openvpn_password"

      body =
        conn |> put("/api/v1/config/#{key}", %{"value" => "another-secret-xyz"}) |> response(200)

      refute body =~ "another-secret-xyz"
      body = conn |> delete("/api/v1/config/#{key}") |> response(200)
      refute body =~ "another-secret-xyz"
    end
  end

  describe "auth settings set by environment variable" do
    setup %{conn: conn, token: token} do
      originals =
        Map.new(~w(OIDC_LINK_BY_EMAIL OIDC_SCOPES OIDC_DEFAULT_ROLE), &{&1, System.get_env(&1)})

      on_exit(fn ->
        Enum.each(originals, fn
          {name, nil} -> System.delete_env(name)
          {name, value} -> System.put_env(name, value)
        end)
      end)

      %{conn: put_req_header(conn, "authorization", "Bearer #{token}")}
    end

    for {key, env, value} <- [
          {"auth.oidc_link_by_email", "OIDC_LINK_BY_EMAIL", "true"},
          {"auth.oidc_scopes", "OIDC_SCOPES", "openid email"},
          {"auth.oidc_default_role", "OIDC_DEFAULT_ROLE", "readonly"}
        ] do
      test "#{key} reports #{env} as its source and refuses UI edits", %{conn: conn} do
        System.put_env(unquote(env), unquote(value))

        assert %{"data" => %{"source" => "environment_variable"}} =
                 conn |> get("/api/v1/config/#{unquote(key)}") |> json_response(200)

        assert conn
               |> put("/api/v1/config/#{unquote(key)}", %{"value" => "x"})
               |> json_response(403)
      end
    end
  end

  describe "config_key_to_env_var/1" do
    # Every built-in torrent key resolves to its variable, so an env-set one
    # reports source environment_variable and update/delete refuse it.
    test "maps every built_in_torrent key to its schema variable" do
      for {field, env} <- Mydia.Config.Schema.BuiltInTorrent.env_vars() do
        assert MydiaWeb.Api.ConfigController.config_key_to_env_var("built_in_torrent.#{field}") ==
                 env
      end

      for {field, env} <- Mydia.Config.Schema.Vpn.env_vars() do
        assert MydiaWeb.Api.ConfigController.config_key_to_env_var("vpn.#{field}") == env
      end

      assert MydiaWeb.Api.ConfigController.config_key_to_env_var("server.port") == "PORT"
      assert MydiaWeb.Api.ConfigController.config_key_to_env_var("built_in_torrent.nope") == nil
    end
  end

  describe "cardigann.engine" do
    alias Mydia.Indexers.Cardigann.EngineSwitcher
    alias Mydia.Settings.ConfigSetting

    setup %{conn: conn, token: token} do
      runtime = Application.get_env(:mydia, :runtime_config)
      Application.put_env(:mydia, :fake_wasm_engine_pid, self())
      Application.delete_env(:mydia, :fake_wasm_engine_status)
      Mydia.Repo.delete_all(ConfigSetting)
      {:ok, _} = Mydia.Config.Loader.reload()

      # A switcher owned by this test under the default name the controller
      # calls; the application's own (if Cardigann was on at boot) is restored.
      Supervisor.terminate_child(Mydia.Supervisor, EngineSwitcher)
      start_supervised!(EngineSwitcher)

      # Restore the config before restarting the application's switcher: it
      # boots into whatever engine the runtime config names.
      on_exit(fn ->
        Application.put_env(:mydia, :runtime_config, runtime)
        Application.delete_env(:mydia, :fake_wasm_engine_pid)
        System.delete_env("CARDIGANN_ENGINE")
        :persistent_term.erase({EngineSwitcher, :active})
        Supervisor.restart_child(Mydia.Supervisor, EngineSwitcher)
        Mydia.Indexers.register_adapters()
      end)

      %{conn: put_req_header(conn, "authorization", "Bearer #{token}")}
    end

    test "PUT applies the engine at runtime", %{conn: conn} do
      conn = put(conn, "/api/v1/config/cardigann.engine", %{"value" => "prowlarr"})
      assert json_response(conn, 200)

      assert_receive {:fake_engine, :ensure_started}
      assert %{desired: :prowlarr} = EngineSwitcher.status()
      assert Mydia.Indexers.Cardigann.EngineSetting.setting() == :prowlarr

      assert %{value: "prowlarr", category: :cardigann} =
               Mydia.Settings.get_config_setting_by_key("cardigann.engine")
    end

    test "PUT rejects an unknown engine", %{conn: conn} do
      conn = put(conn, "/api/v1/config/cardigann.engine", %{"value" => "nonsense"})
      assert %{"error" => "Validation failed"} = json_response(conn, 422)
      assert Mydia.Settings.get_config_setting_by_key("cardigann.engine") == nil
    end

    test "PUT is forbidden while CARDIGANN_ENGINE is set", %{conn: conn} do
      System.put_env("CARDIGANN_ENGINE", "builtin")
      conn = put(conn, "/api/v1/config/cardigann.engine", %{"value" => "prowlarr"})
      assert json_response(conn, 403)
    end

    test "DELETE resets the engine to builtin", %{conn: conn} do
      put(conn, "/api/v1/config/cardigann.engine", %{"value" => "prowlarr"})

      conn = delete(conn, "/api/v1/config/cardigann.engine")
      assert json_response(conn, 200)

      assert %{desired: :builtin, active: :builtin} = EngineSwitcher.status()
      assert Mydia.Indexers.Cardigann.EngineSetting.setting() == :builtin
    end
  end

  describe "remote_access.relay_urls" do
    @key "remote_access.relay_urls"

    setup %{conn: conn, token: token} do
      runtime = Application.get_env(:mydia, :runtime_config)
      original_env = System.get_env("IROH_RELAY_URL")
      System.delete_env("IROH_RELAY_URL")

      on_exit(fn ->
        Application.put_env(:mydia, :runtime_config, runtime)

        case original_env do
          nil -> System.delete_env("IROH_RELAY_URL")
          value -> System.put_env("IROH_RELAY_URL", value)
        end
      end)

      %{conn: put_req_header(conn, "authorization", "Bearer #{token}")}
    end

    test "PUT saves a list of https relays", %{conn: conn} do
      conn =
        put(conn, "/api/v1/config/#{@key}", %{
          "value" => "https://a.test, https://b.test",
          "description" => "home relay"
        })

      assert %{"data" => %{"value" => "https://a.test,https://b.test", "source" => "database"}} =
               json_response(conn, 200)

      assert %{value: "https://a.test,https://b.test", description: "home relay"} =
               Mydia.Settings.get_config_setting_by_key(@key)

      assert Mydia.Player.RemoteAccess.relay_urls() == ["https://a.test", "https://b.test"]
    end

    test "PUT rejects a relay that is not https and stores nothing", %{conn: conn} do
      conn = put(conn, "/api/v1/config/#{@key}", %{"value" => "http://relay.test"})

      assert %{"error" => "Validation failed"} = json_response(conn, 422)
      assert Mydia.Settings.get_config_setting_by_key(@key) == nil
    end

    test "PUT is forbidden while IROH_RELAY_URL is set", %{conn: conn} do
      System.put_env("IROH_RELAY_URL", "https://pinned.test")
      conn = put(conn, "/api/v1/config/#{@key}", %{"value" => "https://a.test"})
      assert json_response(conn, 403)
    end

    test "DELETE clears the relays", %{conn: conn} do
      put(conn, "/api/v1/config/#{@key}", %{"value" => "https://a.test"})

      conn = delete(conn, "/api/v1/config/#{@key}")
      assert %{"data" => %{"source" => "yaml_or_default"}} = json_response(conn, 200)
      assert Mydia.Settings.get_config_setting_by_key(@key) == nil
      assert Mydia.Player.RemoteAccess.relay_urls() == []
    end
  end
end
