defmodule Mydia.Downloads.BuiltIn.SettingsTest do
  use Mydia.DataCase, async: true

  import Mydia.DownloadsFixtures

  alias Mydia.Config.Schema.BuiltInTorrent
  alias Mydia.Config.Schema.Vpn
  alias Mydia.Downloads.BuiltIn
  alias Mydia.Downloads.BuiltIn.Config
  alias Mydia.Downloads.BuiltIn.Settings
  alias Mydia.Settings, as: AppSettings

  @no_env &__MODULE__.no_env/1
  @ok_reload &__MODULE__.ok_reload/0

  def no_env(_name), do: nil
  def ok_reload, do: {:ok, :reloaded}

  # The VPN form fields (`vpn_provider`) are saved as `vpn.provider`.
  defp key("vpn_" <> field), do: "vpn.#{field}"
  defp key(field), do: "built_in_torrent.#{field}"

  defp category("vpn_" <> _), do: :vpn
  defp category(_field), do: :built_in_torrent

  defp row(field), do: AppSettings.get_config_setting_by_key(key(field))

  defp put_row(field, value) do
    {:ok, _} =
      AppSettings.upsert_config_setting(%{
        key: key(field),
        value: value,
        category: category(field)
      })
  end

  defp changeset(params, current \\ %BuiltInTorrent{}, vpn \\ %Vpn{}) do
    Settings.form_changeset(params, current, getenv: @no_env, vpn: vpn)
  end

  defp vpn(extra) do
    Map.merge(
      %{"vpn_enabled" => "true", "vpn_provider" => "mullvad", "vpn_type" => "openvpn"},
      extra
    )
  end

  defp creds, do: %{"vpn_openvpn_user" => "u", "vpn_openvpn_password" => "p"}

  describe "form_changeset/3" do
    test "accepts a provider with a supported type" do
      cs = changeset(vpn(creds()))
      assert cs.valid?
      assert cs.action == :validate
    end

    test "rejects a negative ratio and an unknown action" do
      cs = changeset(%{"seed_ratio" => "-0.5", "seed_goal_action" => "delete"})
      assert Keyword.has_key?(cs.errors, :seed_ratio)
      assert Keyword.has_key?(cs.errors, :seed_goal_action)
    end

    test "rejects a negative seed time" do
      cs = changeset(%{"seed_time" => "-1"})
      assert Keyword.has_key?(cs.errors, :seed_time)
    end

    test "rejects a type the provider lacks" do
      cs =
        changeset(
          vpn(%{
            "vpn_provider" => "private internet access",
            "vpn_type" => "wireguard",
            "vpn_wireguard_private_key" => "k",
            "vpn_wireguard_addresses" => "10.0.0.2/32"
          })
        )

      assert Keyword.has_key?(cs.errors, :vpn_type)
    end

    test "rejects an unknown provider" do
      cs = changeset(vpn(%{"vpn_provider" => "nopevpn"}))
      assert Keyword.has_key?(cs.errors, :vpn_provider)
    end

    test "rejects port forwarding on a provider without it" do
      cs = changeset(vpn(Map.put(creds(), "vpn_port_forwarding", "true")))
      assert Keyword.has_key?(cs.errors, :vpn_port_forwarding)
    end

    test "allows port forwarding where supported" do
      cs =
        changeset(
          vpn(
            Map.merge(creds(), %{
              "vpn_provider" => "protonvpn",
              "vpn_port_forwarding" => "true"
            })
          )
        )

      assert cs.valid?
    end

    test "rejects a newline in any value" do
      cs = changeset(vpn(%{"vpn_openvpn_user" => "u", "vpn_openvpn_password" => "a\nb"}))
      assert Keyword.has_key?(cs.errors, :vpn_openvpn_password)

      cs = changeset(%{"vpn_server_cities" => "Oslo\rBerlin"})
      assert Keyword.has_key?(cs.errors, :vpn_server_cities)
    end

    test "caps every VPN text field at 4096 bytes, secrets included" do
      long = String.duplicate("é", 2049)

      for field <- ~w(vpn_openvpn_user vpn_openvpn_password vpn_wireguard_private_key
                      vpn_wireguard_addresses vpn_server_countries vpn_server_regions
                      vpn_server_cities vpn_server_hostnames vpn_provider vpn_type) do
        cs = changeset(%{field => long})
        assert Keyword.has_key?(cs.errors, String.to_existing_atom(field)), field
      end

      cs = changeset(%{"vpn_server_countries" => String.duplicate("a", 4096)})
      refute Keyword.has_key?(cs.errors, :vpn_server_countries)
    end

    test "the pia alias is validated as private internet access" do
      cs = changeset(vpn(%{"vpn_provider" => "pia", "vpn_port_forwarding" => "true"}))
      refute Keyword.has_key?(cs.errors, :vpn_provider)
      refute Keyword.has_key?(cs.errors, :vpn_port_forwarding)
      assert Keyword.has_key?(cs.errors, :vpn_openvpn_user)
      assert Keyword.has_key?(cs.errors, :vpn_openvpn_password)

      cs = changeset(vpn(%{"vpn_provider" => "pia", "vpn_type" => "wireguard"}))
      assert Keyword.has_key?(cs.errors, :vpn_type)
    end

    test "openvpn needs a user and password when the VPN is on" do
      cs = changeset(vpn(%{}))
      assert Keyword.has_key?(cs.errors, :vpn_openvpn_user)
      assert Keyword.has_key?(cs.errors, :vpn_openvpn_password)
    end

    test "a saved password satisfies the password requirement" do
      put_row("vpn_openvpn_password", "saved")
      cs = changeset(vpn(%{"vpn_openvpn_user" => "u", "vpn_openvpn_password" => ""}))
      assert cs.valid?
    end

    test "wireguard needs a private key and addresses" do
      cs = changeset(vpn(%{"vpn_type" => "wireguard"}))
      assert Keyword.has_key?(cs.errors, :vpn_wireguard_private_key)
      assert Keyword.has_key?(cs.errors, :vpn_wireguard_addresses)

      cs =
        changeset(
          vpn(%{
            "vpn_type" => "wireguard",
            "vpn_wireguard_private_key" => "k",
            "vpn_wireguard_addresses" => "10.0.0.2/32"
          })
        )

      assert cs.valid?
    end

    test "providers that take no username skip the credential check" do
      cs = changeset(vpn(%{"vpn_provider" => "airvpn"}))
      refute Keyword.has_key?(cs.errors, :vpn_openvpn_user)
    end

    test "nothing is required while the VPN is off" do
      assert changeset(%{"vpn_enabled" => "false"}).valid?
    end

    test "env-sourced fields are not validated" do
      getenv = fn
        "MYDIA_VPN_SERVICE_PROVIDER" -> "mullvad"
        _ -> nil
      end

      cs =
        Settings.form_changeset(
          %{
            "vpn_provider" => "garbage",
            "vpn_openvpn_user" => "u",
            "vpn_openvpn_password" => "p"
          },
          %BuiltInTorrent{},
          getenv: getenv,
          vpn: %Vpn{enabled: true, provider: "mullvad", type: "openvpn"}
        )

      assert cs.valid?
    end

    test "rejects out-of-range ports" do
      cs = changeset(%{"listen_port" => "70000"})
      assert Keyword.has_key?(cs.errors, :listen_port)
    end

    test "priority must be a positive integer" do
      assert changeset(%{"priority" => "1"}).valid?
      assert Keyword.has_key?(changeset(%{"priority" => "0"}).errors, :priority)
      assert Keyword.has_key?(changeset(%{"priority" => "abc"}).errors, :priority)
    end

    test "min_free_space_gb accepts zero and rejects negatives" do
      assert changeset(%{"min_free_space_gb" => "0"}).valid?
      assert changeset(%{"min_free_space_gb" => "12"}).valid?
      cs = changeset(%{"min_free_space_gb" => "-1"})
      assert Keyword.has_key?(cs.errors, :min_free_space_gb)
    end

    test "rate limits accept 16..4194303 KiB/s, and blank means unlimited" do
      assert changeset(%{"download_limit_kib" => "16", "upload_limit_kib" => "4194303"}).valid?
      assert changeset(%{"download_limit_kib" => "", "upload_limit_kib" => ""}).valid?

      for bad <- ["0", "15", "4194304", "-1"] do
        cs = changeset(%{"download_limit_kib" => bad, "upload_limit_kib" => bad})
        assert Keyword.has_key?(cs.errors, :download_limit_kib)
        assert Keyword.has_key?(cs.errors, :upload_limit_kib)
      end
    end

    test "enabled accepts only automatic, true or false" do
      assert changeset(%{"enabled" => "automatic"}).valid?
      assert changeset(%{"enabled" => "true"}).valid?
      refute changeset(%{"enabled" => "maybe"}).valid?
    end
  end

  describe "save/2" do
    defp save(params, opts \\ []) do
      Settings.save(params, Keyword.merge([getenv: @no_env, reload: @ok_reload], opts))
    end

    test "writes encoded values" do
      assert :ok =
               save(
                 vpn(
                   Map.merge(creds(), %{"listen_port" => "6881", "vpn_server_cities" => "Oslo"})
                 )
               )

      assert row("vpn_enabled").value == "true"
      assert row("vpn_provider").value == "mullvad"
      assert row("listen_port").value == "6881"
      assert row("vpn_server_cities").value == "Oslo"
      assert row("vpn_openvpn_password").value == "p"
      assert row("vpn_provider").key == "vpn.provider"
      assert row("vpn_provider").category == :vpn
      assert row("listen_port").category == :built_in_torrent

      assert {:ok, [:vpn, :provider], "mullvad"} =
               Mydia.Config.Schema.Paths.cast_overlay("vpn.provider", "mullvad")

      assert {:ok, [:built_in_torrent, :listen_port], 6881} =
               Mydia.Config.Schema.Paths.cast_overlay("built_in_torrent.listen_port", "6881")
    end

    test "saves and casts back seeding fields" do
      assert :ok =
               save(%{
                 "seed_ratio" => "2.0",
                 "seed_time" => "60",
                 "seed_goal_action" => "remove"
               })

      assert row("seed_ratio").value == "2.0"
      assert row("seed_time").value == "60"
      assert row("seed_goal_action").value == "remove"

      alias Mydia.Config.Schema.Paths

      assert {:ok, [:built_in_torrent, :seed_ratio], 2.0} =
               Paths.cast_overlay("built_in_torrent.seed_ratio", "2.0")

      assert {:ok, [:built_in_torrent, :seed_time], 60} =
               Paths.cast_overlay("built_in_torrent.seed_time", "60")
    end

    test "a fractional ratio round-trips" do
      assert :ok = save(%{"seed_ratio" => "1.25"})
      assert row("seed_ratio").value == "1.25"
    end

    test "env-set seeding fields are read-only" do
      getenv = fn
        "MYDIA_TORRENT_SEED_RATIO" -> "3.0"
        _ -> nil
      end

      assert :ok = save(%{"seed_ratio" => "1.0", "seed_time" => "30"}, getenv: getenv)
      assert row("seed_ratio") == nil
      assert row("seed_time").value == "30"
    end

    test "records updated_by_id" do
      user = Mydia.AccountsFixtures.user_fixture()
      assert :ok = save(%{"listen_port" => "6881"}, updated_by_id: user.id)
      assert row("listen_port").updated_by_id == user.id
    end

    test "a blank secret keeps the stored value" do
      put_row("vpn_openvpn_password", "keepme")
      assert :ok = save(vpn(%{"vpn_openvpn_user" => "u", "vpn_openvpn_password" => ""}))
      assert row("vpn_openvpn_password").value == "keepme"
    end

    test "an env-locked field gets no row" do
      getenv = fn
        "MYDIA_TORRENT_PORT" -> "7000"
        _ -> nil
      end

      assert :ok = save(%{"listen_port" => "6881", "api_port" => "4000"}, getenv: getenv)
      assert row("listen_port") == nil
      assert row("api_port").value == "4000"
    end

    test "enabled automatic deletes the row" do
      put_row("enabled", "true")
      assert :ok = save(%{"enabled" => "automatic"})
      assert row("enabled") == nil
      assert :ok = save(%{"enabled" => "false"})
      assert row("enabled").value == "false"
    end

    test "a blank text field deletes its row" do
      put_row("vpn_server_cities", "Oslo")
      assert :ok = save(%{"vpn_server_cities" => ""})
      assert row("vpn_server_cities") == nil
    end

    test "an invalid form returns the changeset and writes nothing" do
      assert {:error, %Ecto.Changeset{}} = save(vpn(%{"vpn_provider" => "nopevpn"}))
      assert row("vpn_provider") == nil
    end

    test "a failing reload rolls back every row" do
      assert {:error, %Ecto.Changeset{}} =
               save(%{"listen_port" => "6881", "api_port" => "4000"},
                 reload: fn -> {:error, :boom} end
               )

      assert row("listen_port") == nil
      assert row("api_port") == nil
    end

    test "ignores params that are not form fields and env-locked secrets" do
      getenv = fn
        "MYDIA_VPN_OPENVPN_PASSWORD" -> "from-env"
        _ -> nil
      end

      assert :ok =
               save(
                 %{
                   "listen_port" => "6881",
                   "updated_by_id" => "999",
                   "category" => "server",
                   "bogus" => "x",
                   "vpn_openvpn_password" => "typed-secret"
                 },
                 getenv: getenv
               )

      rows = AppSettings.list_config_settings()
      assert Enum.map(rows, & &1.key) == ["built_in_torrent.listen_port"]
      assert [%{category: :built_in_torrent, updated_by_id: nil}] = rows
    end

    test "whitespace-only text deletes the row" do
      put_row("vpn_server_cities", "Oslo")
      assert :ok = save(%{"vpn_server_cities" => "   "})
      assert row("vpn_server_cities") == nil
    end

    test "error changesets never expose secrets" do
      put_row("vpn_wireguard_private_key", "stored-wg-secret")
      secret = "typed-ovpn-secret"
      params = vpn(%{"vpn_openvpn_user" => "u", "vpn_openvpn_password" => secret})

      # failing validation
      assert {:error, cs} = save(Map.put(params, "vpn_provider", "nopevpn"))
      refute inspect(cs) =~ secret
      refute inspect(cs) =~ "stored-wg-secret"

      # failing reload, whose reason holds the secret
      assert {:error, cs} = save(params, reload: fn -> {:error, {:leaked, secret}} end)
      refute inspect(cs) =~ secret
      refute inspect(cs) =~ "stored-wg-secret"
      {message, _} = Keyword.fetch!(cs.errors, :base)
      refute message =~ secret
      assert row("vpn_openvpn_password") == nil

      # the form changeset is clean too
      refute inspect(changeset(params, %BuiltInTorrent{}, %Vpn{openvpn_password: secret})) =~
               secret
    end

    test "reload runs once after the writes" do
      parent = self()

      save(%{"listen_port" => "6881"},
        reload: fn ->
          send(parent, {:reloaded, row("listen_port")})
          {:ok, :reloaded}
        end
      )

      assert_received {:reloaded, %{value: "6881"}}
    end
  end

  describe "sources/1" do
    test "reports env, database and default" do
      put_row("api_port", "4000")

      getenv = fn
        "MYDIA_TORRENT_PORT" -> "7000"
        _ -> nil
      end

      sources = Settings.sources(getenv)
      assert sources.listen_port == :env
      assert sources.api_port == :database
      assert sources.download_path == :default
    end
  end

  describe "secret_saved?/1" do
    test "is true only for a non-blank stored value" do
      refute Settings.secret_saved?(:vpn_openvpn_password)
      put_row("vpn_openvpn_password", "x")
      assert Settings.secret_saved?(:vpn_openvpn_password)
    end
  end

  describe "active_download_count/0" do
    test "counts unfinished built-in downloads only" do
      name = BuiltIn.name()
      download_fixture(%{download_client: name})
      download_fixture(%{download_client: name, completed_at: DateTime.utc_now(:second)})
      download_fixture(%{download_client: "other"})

      assert Settings.active_download_count() == 1
    end
  end

  describe "off_reason/1" do
    test "names the cause of an off client" do
      assert Settings.off_reason(%Config{warnings: [{:reserved_name_taken}]}) == :name_taken
      assert Settings.off_reason(%Config{}, @no_env) == :automatic
      assert Settings.off_reason(nil, @no_env) == :automatic

      put_row("enabled", "false")
      assert Settings.off_reason(%Config{}, @no_env) == :ui

      env = fn
        "MYDIA_TORRENT_ENABLED" -> "false"
        _ -> nil
      end

      assert Settings.off_reason(%Config{}, env) == :env
    end

    test "automatic with rqbit missing and no other client names the binary" do
      assert Settings.off_reason(%Config{rqbit_missing?: true}, @no_env) == :rqbit_missing

      put_row("enabled", "false")
      assert Settings.off_reason(%Config{rqbit_missing?: true}, @no_env) == :ui
    end

    test "accepts sources already read" do
      sources = Settings.sources(@no_env)
      assert Settings.off_reason(nil, sources) == :automatic
      assert Settings.off_reason(nil, %{sources | enabled: :env}) == :env

      assert Settings.off_reason(%Config{warnings: [{:reserved_name_taken}]}, sources) ==
               :name_taken
    end
  end

  describe "disruptive_change/3" do
    @running %Config{enabled?: true}
    # Automatic resolves off: another torrent client, no marker, no rqbit.
    @auto_off [
      clients: {[:qbittorrent], false},
      env: %{},
      find_executable: &__MODULE__.no_env/1,
      file_exists?: &__MODULE__.never/1
    ]

    def never(_path), do: false
    def rqbit("rqbit"), do: "/usr/bin/rqbit"

    defp active_download, do: download_fixture(%{download_client: BuiltIn.name()})

    test "nothing is disruptive when the client does not run" do
      active_download()
      assert Settings.disruptive_change(%{"enabled" => "false"}, nil, @auto_off) == nil
    end

    test "turning off with active downloads names the count" do
      active_download()
      active_download()

      assert Settings.disruptive_change(%{"enabled" => "false"}, @running, @auto_off) ==
               {:disable, 2}
    end

    test "turning off with nothing active does not ask" do
      assert Settings.disruptive_change(%{"enabled" => "false"}, @running, @auto_off) == nil
    end

    test "automatic that resolves to off asks like false" do
      active_download()

      assert Settings.disruptive_change(%{"enabled" => "automatic"}, @running, @auto_off) ==
               {:disable, 1}
    end

    test "automatic that resolves to on does not ask" do
      active_download()

      new_install =
        Keyword.merge(@auto_off, clients: {[], false}, find_executable: &__MODULE__.rqbit/1)

      assert Settings.disruptive_change(%{"enabled" => "automatic"}, @running, new_install) == nil

      marker = Keyword.put(@auto_off, :file_exists?, fn _ -> true end)
      assert Settings.disruptive_change(%{"enabled" => "automatic"}, @running, marker) == nil
    end

    test "unreadable clients never resolve automatic to on" do
      active_download()
      opts = Keyword.merge(@auto_off, clients: :unknown, find_executable: &__MODULE__.rqbit/1)

      assert Settings.disruptive_change(%{"enabled" => "automatic"}, @running, opts) ==
               {:disable, 1}
    end

    test "on keeps it running" do
      active_download()
      assert Settings.disruptive_change(%{"enabled" => "true"}, @running, @auto_off) == nil
    end

    test "turning the VPN off while it runs asks" do
      vpn_on = [{:vpn_on?, true} | @auto_off]
      vpn_off = [{:vpn_on?, false} | @auto_off]

      assert Settings.disruptive_change(%{"vpn_enabled" => "false"}, @running, vpn_on) ==
               :vpn_off

      assert Settings.disruptive_change(%{"vpn_enabled" => "true"}, @running, vpn_on) == nil
      assert Settings.disruptive_change(%{"vpn_enabled" => "false"}, @running, vpn_off) == nil
    end
  end
end
