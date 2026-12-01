defmodule Mydia.Downloads.BuiltIn.SettingsTest do
  use Mydia.DataCase, async: true

  import Mydia.DownloadsFixtures

  alias Mydia.Config.Schema.BuiltInTorrent
  alias Mydia.Downloads.BuiltIn
  alias Mydia.Downloads.BuiltIn.Config
  alias Mydia.Downloads.BuiltIn.Settings
  alias Mydia.Settings, as: AppSettings

  @no_env &__MODULE__.no_env/1
  @ok_reload &__MODULE__.ok_reload/0

  def no_env(_name), do: nil
  def ok_reload, do: {:ok, :reloaded}

  defp key(field), do: "built_in_torrent.#{field}"

  defp row(field), do: AppSettings.get_config_setting_by_key(key(field))

  defp put_row(field, value) do
    {:ok, _} =
      AppSettings.upsert_config_setting(%{
        key: key(field),
        value: value,
        category: :built_in_torrent
      })
  end

  defp changeset(params, current \\ %BuiltInTorrent{}) do
    Settings.form_changeset(params, current, getenv: @no_env)
  end

  describe "form_changeset/3" do
    test "accepts the through_vpn toggle" do
      cs = changeset(%{"through_vpn" => "false"})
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
      assert :ok = save(%{"listen_port" => "6881", "through_vpn" => "false"})

      assert row("listen_port").value == "6881"
      assert row("through_vpn").value == "false"
      assert row("listen_port").category == :built_in_torrent

      assert {:ok, [:built_in_torrent, :listen_port], 6881} =
               Mydia.Config.Schema.Paths.cast_overlay("built_in_torrent.listen_port", "6881")

      assert {:ok, [:built_in_torrent, :through_vpn], false} =
               Mydia.Config.Schema.Paths.cast_overlay("built_in_torrent.through_vpn", "false")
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
      put_row("download_path", "/tmp/x")
      assert :ok = save(%{"download_path" => ""})
      assert row("download_path") == nil
    end

    test "an invalid form returns the changeset and writes nothing" do
      assert {:error, %Ecto.Changeset{}} = save(%{"seed_ratio" => "-1"})
      assert row("seed_ratio") == nil
    end

    test "a failing reload rolls back every row" do
      assert {:error, %Ecto.Changeset{}} =
               save(%{"listen_port" => "6881", "api_port" => "4000"},
                 reload: fn -> {:error, :boom} end
               )

      assert row("listen_port") == nil
      assert row("api_port") == nil
    end

    test "ignores params that are not form fields" do
      assert :ok =
               save(%{
                 "listen_port" => "6881",
                 "updated_by_id" => "999",
                 "category" => "server",
                 "bogus" => "x"
               })

      rows = AppSettings.list_config_settings()
      assert Enum.map(rows, & &1.key) == ["built_in_torrent.listen_port"]
      assert [%{category: :built_in_torrent, updated_by_id: nil}] = rows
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

      assert Settings.off_reason(%Config{warnings: [{:tunneled_low_port, 443, 3030}]}, @no_env) ==
               {:tunneled_low_port, 443, 3030}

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

    test "turning torrent routing through the VPN off asks while tunneled" do
      tunneled = %Config{enabled?: true, tunnel?: true}
      on = [{:vpn_on?, true} | @auto_off]
      off = [{:vpn_on?, false} | @auto_off]

      assert Settings.disruptive_change(%{"through_vpn" => "false"}, tunneled, on) ==
               :through_vpn_off

      assert Settings.disruptive_change(%{"through_vpn" => "true"}, tunneled, on) == nil
      assert Settings.disruptive_change(%{"through_vpn" => "false"}, tunneled, off) == nil
      assert Settings.disruptive_change(%{"through_vpn" => "false"}, @running, on) == nil
    end
  end
end
