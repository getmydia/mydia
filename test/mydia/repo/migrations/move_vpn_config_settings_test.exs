defmodule Mydia.Repo.Migrations.MoveVpnConfigSettingsTest do
  use Mydia.MigrationCase

  Code.require_file("priv/repo/migrations/20261128174841_move_vpn_config_settings.exs")

  alias Mydia.Repo.Migrations.MoveVpnConfigSettings

  @version 20_261_128_174_841

  defp build_schema do
    sql!("""
    CREATE TABLE config_settings (
      id TEXT PRIMARY KEY NOT NULL,
      key TEXT NOT NULL,
      value TEXT,
      category TEXT NOT NULL,
      description TEXT,
      updated_by_id TEXT,
      inserted_at TEXT NOT NULL,
      updated_at TEXT NOT NULL
    )
    """)

    sql!("CREATE UNIQUE INDEX config_settings_key_index ON config_settings (key)")
  end

  defp insert_setting(id, key, value, category) do
    sql!(
      """
      INSERT INTO config_settings (id, key, value, category, inserted_at, updated_at)
      VALUES (?, ?, ?, ?, '2026-01-01 00:00:00', '2026-01-01 00:00:00')
      """,
      [id, key, value, category]
    )
  end

  defp setting_rows,
    do: sql!("SELECT key, value, category FROM config_settings ORDER BY key").rows

  defp seed do
    build_schema()
    insert_setting("s1", "built_in_torrent.vpn_provider", "mullvad", "built_in_torrent")
    insert_setting("s2", "built_in_torrent.vpn_enabled", "true", "built_in_torrent")
    insert_setting("s3", "built_in_torrent.listen_port", "51413", "built_in_torrent")
    insert_setting("s4", "built_in_torrent.vpn_port_forwarding", "true", "built_in_torrent")
  end

  @tag :tmp_dir
  test "up moves the vpn_ keys to the vpn section and leaves the rest" do
    seed()

    run_migration!(MoveVpnConfigSettings, @version)

    assert setting_rows() == [
             ["built_in_torrent.listen_port", "51413", "built_in_torrent"],
             ["vpn.enabled", "true", "vpn"],
             ["vpn.port_forwarding", "true", "vpn"],
             ["vpn.provider", "mullvad", "vpn"]
           ]
  end

  @tag :tmp_dir
  test "down restores the original keys and category" do
    seed()

    run_migration!(MoveVpnConfigSettings, @version)
    rollback_migration!(MoveVpnConfigSettings, @version)

    assert setting_rows() == [
             ["built_in_torrent.listen_port", "51413", "built_in_torrent"],
             ["built_in_torrent.vpn_enabled", "true", "built_in_torrent"],
             ["built_in_torrent.vpn_port_forwarding", "true", "built_in_torrent"],
             ["built_in_torrent.vpn_provider", "mullvad", "built_in_torrent"]
           ]
  end
end
