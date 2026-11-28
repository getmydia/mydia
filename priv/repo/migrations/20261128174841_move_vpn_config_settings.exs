defmodule Mydia.Repo.Migrations.MoveVpnConfigSettings do
  @moduledoc """
  Moves the VPN settings from `built_in_torrent.vpn_<field>` rows of
  `config_settings` to `vpn.<field>` rows, with category `vpn`.

  The VPN is no longer a part of the built-in torrent client, so its keys
  leave that section. `down/0` restores the old keys and category.
  """

  use Ecto.Migration

  def up do
    execute("""
    UPDATE config_settings
    SET key = 'vpn.' || substr(key, 22), category = 'vpn'
    WHERE key LIKE 'built_in_torrent.vpn\\_%' ESCAPE '\\'
    """)
  end

  def down do
    execute("""
    UPDATE config_settings
    SET key = 'built_in_torrent.vpn_' || substr(key, 5), category = 'built_in_torrent'
    WHERE key LIKE 'vpn.%'
    """)
  end
end
