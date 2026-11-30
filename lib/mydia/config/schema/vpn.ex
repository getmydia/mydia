defmodule Mydia.Config.Schema.Vpn do
  @moduledoc """
  The `vpn` section of `Mydia.Config.Schema`: the optional gluetun VPN that the
  built-in torrent client (and, later, other outbound traffic) goes through.

  These fields used to live in `built_in_torrent` with a `vpn_` prefix. The
  environment variables kept their names; the database keys moved from
  `built_in_torrent.vpn_<field>` to `vpn.<field>`.

  `enabled` is implied by a non-blank `MYDIA_VPN_SERVICE_PROVIDER`.

  `provider` and `type` are plain trimmed, downcased strings. They are
  validated against the provider table by the settings form, not here, so an
  env value naming a newer provider cannot fail the whole config load.
  """

  use Ecto.Schema
  import Ecto.Changeset

  @primary_key false
  embedded_schema do
    field :enabled, :boolean, default: false
    field :provider, :string
    field :type, :string
    field :openvpn_user, :string
    field :openvpn_password, :string, redact: true
    field :wireguard_private_key, :string, redact: true
    field :wireguard_addresses, :string
    field :server_countries, :string
    field :server_regions, :string
    field :server_cities, :string
    field :server_hostnames, :string
    field :port_forwarding, :boolean, default: false
    field :control_port, :integer, default: 47_800
    field :proxy_port, :integer, default: 47_801
  end

  @type t :: %__MODULE__{}

  @env_vars [
    enabled: "MYDIA_VPN_SERVICE_PROVIDER",
    provider: "MYDIA_VPN_SERVICE_PROVIDER",
    type: "MYDIA_VPN_VPN_TYPE",
    openvpn_user: "MYDIA_VPN_OPENVPN_USER",
    openvpn_password: "MYDIA_VPN_OPENVPN_PASSWORD",
    wireguard_private_key: "MYDIA_VPN_WIREGUARD_PRIVATE_KEY",
    wireguard_addresses: "MYDIA_VPN_WIREGUARD_ADDRESSES",
    server_countries: "MYDIA_VPN_SERVER_COUNTRIES",
    server_regions: "MYDIA_VPN_SERVER_REGIONS",
    server_cities: "MYDIA_VPN_SERVER_CITIES",
    server_hostnames: "MYDIA_VPN_SERVER_HOSTNAMES",
    port_forwarding: "MYDIA_VPN_VPN_PORT_FORWARDING",
    control_port: "MYDIA_VPN_CONTROL_PORT",
    proxy_port: "MYDIA_VPN_PROXY_PORT"
  ]

  @secret_fields [:openvpn_password, :wireguard_private_key]

  @doc "The single field-to-environment-variable table."
  @spec env_vars() :: [{atom(), String.t()}]
  def env_vars, do: @env_vars

  @doc "Fields holding credentials: never rendered, logged or exported."
  @spec secret_fields() :: [atom()]
  def secret_fields, do: @secret_fields

  def changeset(schema, attrs) do
    schema
    |> cast(attrs, Keyword.keys(@env_vars))
    |> normalize_identifier(:provider)
    |> normalize_identifier(:type)
    |> validate_number(:control_port, greater_than_or_equal_to: 1, less_than_or_equal_to: 65_535)
    |> validate_number(:proxy_port, greater_than_or_equal_to: 1, less_than_or_equal_to: 65_535)
  end

  defp normalize_identifier(changeset, field) do
    update_change(changeset, field, fn
      value when is_binary(value) -> value |> String.trim() |> String.downcase()
      value -> value
    end)
  end
end
