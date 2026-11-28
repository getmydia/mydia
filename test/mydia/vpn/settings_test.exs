defmodule Mydia.Vpn.SettingsTest do
  use Mydia.DataCase, async: true

  alias Mydia.Config.Schema.Vpn
  alias Mydia.Settings, as: AppSettings
  alias Mydia.Vpn.Settings

  @no_env &__MODULE__.no_env/1
  @ok_reload &__MODULE__.ok_reload/0

  def no_env(_name), do: nil
  def ok_reload, do: {:ok, :reloaded}

  defp key(field), do: "vpn.#{field}"
  defp row(field), do: AppSettings.get_config_setting_by_key(key(field))

  defp put_row(field, value) do
    {:ok, _} =
      AppSettings.upsert_config_setting(%{key: key(field), value: value, category: :vpn})
  end

  defp changeset(params, current \\ %Vpn{}) do
    Settings.form_changeset(params, current, getenv: @no_env)
  end

  defp vpn(extra) do
    Map.merge(
      %{"enabled" => "true", "provider" => "mullvad", "type" => "openvpn"},
      extra
    )
  end

  defp creds, do: %{"openvpn_user" => "u", "openvpn_password" => "p"}

  defp save(params, opts \\ []) do
    Settings.save(params, Keyword.merge([getenv: @no_env, reload: @ok_reload], opts))
  end

  describe "form_changeset/3" do
    test "accepts a provider with a supported type" do
      cs = changeset(vpn(creds()))
      assert cs.valid?
      assert cs.action == :validate
    end

    test "rejects a type the provider lacks" do
      cs =
        changeset(
          vpn(%{
            "provider" => "private internet access",
            "type" => "wireguard",
            "wireguard_private_key" => "k",
            "wireguard_addresses" => "10.0.0.2/32"
          })
        )

      assert Keyword.has_key?(cs.errors, :type)
    end

    test "rejects an unknown provider" do
      cs = changeset(vpn(%{"provider" => "nopevpn"}))
      assert Keyword.has_key?(cs.errors, :provider)
    end

    test "rejects port forwarding on a provider without it" do
      cs = changeset(vpn(Map.put(creds(), "port_forwarding", "true")))
      assert Keyword.has_key?(cs.errors, :port_forwarding)
    end

    test "allows port forwarding where supported" do
      cs =
        changeset(
          vpn(Map.merge(creds(), %{"provider" => "protonvpn", "port_forwarding" => "true"}))
        )

      assert cs.valid?
    end

    test "rejects a newline in any value" do
      cs = changeset(vpn(%{"openvpn_user" => "u", "openvpn_password" => "a\nb"}))
      assert Keyword.has_key?(cs.errors, :openvpn_password)

      cs = changeset(%{"server_cities" => "Oslo\rBerlin"})
      assert Keyword.has_key?(cs.errors, :server_cities)
    end

    test "caps every text field at 4096 bytes, secrets included" do
      long = String.duplicate("é", 2049)

      for field <- ~w(openvpn_user openvpn_password wireguard_private_key
                      wireguard_addresses server_countries server_regions
                      server_cities server_hostnames provider type) do
        cs = changeset(%{field => long})
        assert Keyword.has_key?(cs.errors, String.to_existing_atom(field)), field
      end

      cs = changeset(%{"server_countries" => String.duplicate("a", 4096)})
      refute Keyword.has_key?(cs.errors, :server_countries)
    end

    test "the pia alias is validated as private internet access" do
      cs = changeset(vpn(%{"provider" => "pia", "port_forwarding" => "true"}))
      refute Keyword.has_key?(cs.errors, :provider)
      refute Keyword.has_key?(cs.errors, :port_forwarding)
      assert Keyword.has_key?(cs.errors, :openvpn_user)
      assert Keyword.has_key?(cs.errors, :openvpn_password)

      cs = changeset(vpn(%{"provider" => "pia", "type" => "wireguard"}))
      assert Keyword.has_key?(cs.errors, :type)
    end

    test "openvpn needs a user and password when the VPN is on" do
      cs = changeset(vpn(%{}))
      assert Keyword.has_key?(cs.errors, :openvpn_user)
      assert Keyword.has_key?(cs.errors, :openvpn_password)
    end

    test "a saved password satisfies the password requirement" do
      put_row("openvpn_password", "saved")
      cs = changeset(vpn(%{"openvpn_user" => "u", "openvpn_password" => ""}))
      assert cs.valid?
    end

    test "a secret the effective config already has (YAML) satisfies the requirement" do
      secret = "yaml-only-secret"
      current = %Vpn{openvpn_password: secret}
      cs = changeset(vpn(%{"openvpn_user" => "u", "openvpn_password" => ""}), current)

      assert cs.valid?
      refute inspect(cs) =~ secret
    end

    test "wireguard needs a private key and addresses" do
      cs = changeset(vpn(%{"type" => "wireguard"}))
      assert Keyword.has_key?(cs.errors, :wireguard_private_key)
      assert Keyword.has_key?(cs.errors, :wireguard_addresses)

      cs =
        changeset(
          vpn(%{
            "type" => "wireguard",
            "wireguard_private_key" => "k",
            "wireguard_addresses" => "10.0.0.2/32"
          })
        )

      assert cs.valid?
    end

    test "providers that take no username skip the credential check" do
      cs = changeset(vpn(%{"provider" => "airvpn"}))
      refute Keyword.has_key?(cs.errors, :openvpn_user)
    end

    test "nothing is required while the VPN is off" do
      assert changeset(%{"enabled" => "false"}).valid?
    end

    test "env-sourced fields are not validated" do
      getenv = fn
        "MYDIA_VPN_SERVICE_PROVIDER" -> "mullvad"
        _ -> nil
      end

      cs =
        Settings.form_changeset(
          %{"provider" => "garbage", "openvpn_user" => "u", "openvpn_password" => "p"},
          %Vpn{enabled: true, provider: "mullvad", type: "openvpn"},
          getenv: getenv
        )

      assert cs.valid?
    end
  end

  describe "save/2" do
    test "writes encoded values under vpn.<field> with category :vpn" do
      assert :ok = save(vpn(Map.merge(creds(), %{"server_cities" => "Oslo"})))

      assert row("enabled").value == "true"
      assert row("provider").value == "mullvad"
      assert row("server_cities").value == "Oslo"
      assert row("openvpn_password").value == "p"
      assert row("provider").key == "vpn.provider"
      assert row("provider").category == :vpn

      assert {:ok, [:vpn, :provider], "mullvad"} =
               Mydia.Config.Schema.Paths.cast_overlay("vpn.provider", "mullvad")
    end

    test "records updated_by_id" do
      user = Mydia.AccountsFixtures.user_fixture()
      assert :ok = save(%{"server_cities" => "Oslo"}, updated_by_id: user.id)
      assert row("server_cities").updated_by_id == user.id
    end

    test "a blank secret keeps the stored value" do
      put_row("openvpn_password", "keepme")
      assert :ok = save(vpn(%{"openvpn_user" => "u", "openvpn_password" => ""}))
      assert row("openvpn_password").value == "keepme"
    end

    test "an env-locked field gets no row" do
      getenv = fn
        "MYDIA_VPN_SERVER_CITIES" -> "Oslo"
        _ -> nil
      end

      assert :ok = save(%{"server_cities" => "Bergen", "server_regions" => "x"}, getenv: getenv)
      assert row("server_cities") == nil
      assert row("server_regions").value == "x"
    end

    test "a blank text field deletes its row" do
      put_row("server_cities", "Oslo")
      assert :ok = save(%{"server_cities" => ""})
      assert row("server_cities") == nil
    end

    test "whitespace-only text deletes the row" do
      put_row("server_cities", "Oslo")
      assert :ok = save(%{"server_cities" => "   "})
      assert row("server_cities") == nil
    end

    test "an invalid form returns the changeset and writes nothing" do
      assert {:error, %Ecto.Changeset{}} = save(vpn(%{"provider" => "nopevpn"}))
      assert row("provider") == nil
    end

    test "a failing reload rolls back every row" do
      assert {:error, %Ecto.Changeset{}} =
               save(%{"server_cities" => "Oslo"}, reload: fn -> {:error, :boom} end)

      assert row("server_cities") == nil
    end

    test "ignores params that are not form fields and env-locked secrets" do
      getenv = fn
        "MYDIA_VPN_OPENVPN_PASSWORD" -> "from-env"
        _ -> nil
      end

      assert :ok =
               save(
                 %{
                   "server_cities" => "Oslo",
                   "updated_by_id" => "999",
                   "category" => "server",
                   "bogus" => "x",
                   "openvpn_password" => "typed-secret"
                 },
                 getenv: getenv
               )

      rows = AppSettings.list_config_settings()
      assert Enum.map(rows, & &1.key) == ["vpn.server_cities"]
      assert [%{category: :vpn, updated_by_id: nil}] = rows
    end

    test "error changesets never expose secrets" do
      put_row("wireguard_private_key", "stored-wg-secret")
      secret = "typed-ovpn-secret"
      params = vpn(%{"openvpn_user" => "u", "openvpn_password" => secret})

      assert {:error, cs} = save(Map.put(params, "provider", "nopevpn"))
      refute inspect(cs) =~ secret
      refute inspect(cs) =~ "stored-wg-secret"

      assert {:error, cs} = save(params, reload: fn -> {:error, {:leaked, secret}} end)
      refute inspect(cs) =~ secret
      refute inspect(cs) =~ "stored-wg-secret"
      {message, _} = Keyword.fetch!(cs.errors, :base)
      refute message =~ secret
      assert row("openvpn_password") == nil

      refute inspect(changeset(params, %Vpn{openvpn_password: secret})) =~ secret
    end
  end

  describe "sources/1 and secret_saved?/1" do
    test "reports env, database and default" do
      put_row("server_regions", "x")

      getenv = fn
        "MYDIA_VPN_SERVER_CITIES" -> "Oslo"
        _ -> nil
      end

      sources = Settings.sources(getenv)
      assert sources.server_cities == :env
      assert sources.server_regions == :database
      assert sources.server_countries == :default
    end

    test "a secret is saved only when its stored value is non-blank" do
      refute Settings.secret_saved?(:openvpn_password)
      put_row("openvpn_password", "x")
      assert Settings.secret_saved?(:openvpn_password)
    end
  end

  describe "disruptive_change/2" do
    test "turning the VPN off while it runs asks" do
      assert Settings.disruptive_change(%{"enabled" => "false"}, vpn_on?: true) == :vpn_off
      assert Settings.disruptive_change(%{"enabled" => "true"}, vpn_on?: true) == nil
      assert Settings.disruptive_change(%{"enabled" => "false"}, vpn_on?: false) == nil
    end
  end
end
