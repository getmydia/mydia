mode = System.argv() |> Enum.at(0, "seed")
kind = System.argv() |> Enum.at(1, "full")

if mode == "migrate" do
  for app <- [:ecto_sql, :bcrypt_elixir, :argon2_elixir, :jason] do
    {:ok, _} = Application.ensure_all_started(app)
  end

  {:ok, _} = Application.ensure_all_started(:exqlite)

  db = System.fetch_env!("UI_SEED_DB")
  current = Application.get_env(:mydia, Mydia.Repo, [])

  Application.put_env(
    :mydia,
    Mydia.Repo,
    Keyword.merge(current,
      database: db,
      pool_size: 2,
      log: false,
      pool: DBConnection.ConnectionPool
    )
  )

  {:ok, _} = Mydia.Repo.start_link()
  migrations = Path.join(:code.lib_dir(:mydia), "priv/repo/migrations")
  Ecto.Migrator.run(Mydia.Repo, migrations, :up, all: true, log: false)
  IO.puts("migrated #{db}")
else
  import Ecto.Query

  alias Mydia.Repo

  password = "parity-password-1234"

  credentials = %{
    "admin" => %{
      "username" => "parity_admin",
      "email" => "parity_admin@example.test",
      "password" => password
    },
    "editor" => %{
      "username" => "parity_editor",
      "email" => "parity_editor@example.test",
      "password" => password
    },
    "guest" => %{
      "username" => "parity_guest",
      "email" => "parity_guest@example.test",
      "password" => password
    },
    "totp" => %{
      "username" => "parity_totp",
      "email" => "parity_totp@example.test",
      "password" => password
    }
  }

  ids =
    if kind != "fresh" do
      admin =
        Mydia.AccountsFixtures.admin_user_fixture(%{
          username: credentials["admin"]["username"],
          email: credentials["admin"]["email"],
          password: password,
          display_name: "Parity Admin"
        })

      if kind == "full" do
        editor =
          Mydia.AccountsFixtures.user_fixture(%{
            username: credentials["editor"]["username"],
            email: credentials["editor"]["email"],
            password: password,
            display_name: "Parity Editor"
          })

        Mydia.AccountsFixtures.user_fixture(%{
          username: credentials["guest"]["username"],
          email: credentials["guest"]["email"],
          password: password,
          role: "guest",
          display_name: "Parity Guest"
        })

        _totp =
          Mydia.AccountsFixtures.totp_user_fixture(%{
            username: credentials["totp"]["username"],
            email: credentials["totp"]["email"],
            password: password,
            display_name: "Parity TOTP"
          })

        base = MydiaWeb.MobileLayoutSeed.insert!(admin)

        {:ok, _api_key, _plain} =
          Mydia.Accounts.create_api_key(admin.id, %{name: "Parity Automation", permissions: ["read"]})

        for attrs <- [
              %{
                media_type: "movie",
                title: "The Fictional Lighthouse",
                year: 2024,
                tmdb_id: 100001,
                status: "pending",
                requester_notes: "Please add this movie.",
                requester_id: editor.id
              },
              %{
                media_type: "tv_show",
                title: "Westmarch Lanterns",
                year: 2019,
                tmdb_id: 100002,
                status: "approved",
                requester_id: editor.id,
                approved_by_id: admin.id,
                approved_at: ~U[2026-05-01 12:00:00Z],
                admin_notes: "Approved for parity seed."
              },
              %{
                media_type: "movie",
                title: "Rejected Fictional Feature",
                year: 2022,
                tmdb_id: 100003,
                status: "rejected",
                requester_id: editor.id,
                rejected_at: ~U[2026-05-02 12:00:00Z],
                rejection_reason: "Not available"
              }
            ] do
          Repo.insert!(struct(Mydia.Media.MediaRequest, attrs))
        end

        import_list =
          Repo.insert!(%Mydia.ImportLists.ImportList{
            name: "Fictional Trending Movies",
            type: "tmdb_trending",
            media_type: "movie",
            enabled: false,
            sync_interval: 1440,
            auto_add: false,
            monitored: true,
            config: %{},
            last_synced_at: ~U[2026-05-01 08:00:00Z]
          })

        Repo.insert!(%Mydia.ImportLists.ImportListItem{
          import_list_id: import_list.id,
          tmdb_id: 200001,
          title: "Fictional Pending Import",
          year: 2024,
          status: "pending",
          discovered_at: ~U[2026-05-01 08:05:00Z]
        })

        Repo.insert!(%Mydia.ImportLists.ImportListItem{
          import_list_id: import_list.id,
          tmdb_id: 200002,
          title: "Fictional Failed Import",
          year: 2023,
          status: "failed",
          skip_reason: "Fictional provider rejected the add",
          discovered_at: ~U[2026-05-01 08:06:00Z]
        })

        Repo.insert!(%Mydia.Settings.MediaServerConfig{
          name: "Fictional Jellyfin",
          type: :jellyfin,
          enabled: false,
          url: "http://127.0.0.1:9",
          token: "fictional-token",
          connection_settings: %{},
          connections: []
        })

        Repo.insert!(%Mydia.Settings.StorageBackend{
          name: "fictional-s3",
          endpoint: "http://127.0.0.1:9",
          region: "us-east-1",
          bucket: "fictional-media",
          access_key_id: "fictional-key",
          secret_access_key: "fictional-secret",
          path_style: true
        })

        _subtitle_provider =
          Mydia.SubtitleProviderFixtures.config_fixture(%{
            name: "Fictional Subtitle Relay",
            type: :relay,
            enabled: false,
            priority: 10
          })

        Repo.insert!(%Mydia.RemoteAccess.RemoteDevice{
          user_id: admin.id,
          device_name: "Parity Phone",
          platform: "ios",
          token_hash: "parity_device_hash_1",
          last_seen_at: ~U[2026-05-01 10:00:00Z]
        })

        Repo.insert!(%Mydia.RemoteAccess.RemoteDevice{
          user_id: admin.id,
          device_name: "Parity Old Tablet",
          platform: "android",
          token_hash: "parity_device_hash_2",
          last_seen_at: ~U[2026-04-01 10:00:00Z],
          revoked_at: ~U[2026-04-02 10:00:00Z]
        })

        imports_path =
          Mydia.SettingsFixtures.library_path_fixture(%{
            path: "/fictional-parity-imports/movies",
            name: "Fictional Imports",
            type: "movies"
          })

        _candidate =
          Mydia.MediaFixtures.import_candidate_fixture(%{
            library_path_id: imports_path.id,
            relative_path: "Fictional.Import.Candidate.2024.mkv"
          })

        episode =
          Repo.one(
            from e in Mydia.Media.Episode,
              where: e.media_item_id == ^base.show,
              order_by: [e.season_number, e.episode_number],
              limit: 1,
              select: e.id
          )

        base
        |> Map.put(:episode, episode)
        |> Map.put(:admin_id, admin.id)
      else
        %{admin_id: admin.id}
      end
    else
      %{}
    end

  result = %{
    "seed" => kind,
    "credentials" => credentials,
    "ids" => Map.new(ids, fn {key, value} -> {Atom.to_string(key), value} end)
  }

  encoded = Jason.encode!(result, pretty: true)

  if path = System.get_env("UI_SEED_OUT") do
    File.write!(path, encoded)
  end

  IO.puts("seeded #{kind}")
  IO.puts(encoded)
end
