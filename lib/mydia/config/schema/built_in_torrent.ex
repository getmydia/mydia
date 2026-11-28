defmodule Mydia.Config.Schema.BuiltInTorrent do
  @moduledoc """
  The `built_in_torrent` section of `Mydia.Config.Schema`: the bundled rqbit
  client.

  The VPN settings live in `Mydia.Config.Schema.Vpn`. `through_vpn` says
  whether this client's traffic goes through that VPN.

  `enabled` is tri-state: `nil` keeps the automatic rule (on when `rqbit` is on
  the `PATH` and no torrent-capable client is configured).

  """

  use Ecto.Schema
  import Ecto.Changeset

  @primary_key false
  embedded_schema do
    field :enabled, :boolean
    field :download_path, :string, default: "/data/downloads"
    field :state_path, :string, default: "/config/rqbit"
    field :listen_port, :integer, default: 51413
    field :api_port, :integer, default: 3030
    field :min_free_space_gb, :integer, default: 5
    # Lower wins against the other download clients, as on theirs.
    field :priority, :integer, default: 10
    # KiB/s; nil is unlimited.
    field :download_limit_kib, :integer
    field :upload_limit_kib, :integer
    # Whether the client's traffic goes through the VPN when one is enabled.
    field :through_vpn, :boolean, default: true
    field :seed_ratio, :float
    field :seed_time, :integer
    field :seed_goal_action, :string, default: "pause"
  end

  @type t :: %__MODULE__{}

  @env_vars [
    enabled: "MYDIA_TORRENT_ENABLED",
    download_path: "MYDIA_TORRENT_DOWNLOAD_PATH",
    state_path: "MYDIA_TORRENT_STATE_PATH",
    listen_port: "MYDIA_TORRENT_PORT",
    api_port: "MYDIA_TORRENT_API_PORT",
    min_free_space_gb: "MYDIA_TORRENT_MIN_FREE_SPACE_GB",
    priority: "MYDIA_TORRENT_PRIORITY",
    download_limit_kib: "MYDIA_TORRENT_DOWNLOAD_LIMIT",
    upload_limit_kib: "MYDIA_TORRENT_UPLOAD_LIMIT",
    through_vpn: "MYDIA_TORRENT_THROUGH_VPN",
    seed_ratio: "MYDIA_TORRENT_SEED_RATIO",
    seed_time: "MYDIA_TORRENT_SEED_TIME",
    seed_goal_action: "MYDIA_TORRENT_SEED_GOAL_ACTION"
  ]

  @seed_goal_actions ~w(pause remove)

  @doc "The accepted `seed_goal_action` values."
  @spec seed_goal_actions() :: [String.t()]
  def seed_goal_actions, do: @seed_goal_actions

  # rqbit takes the limits in bytes per second as a u32, and its limiter's
  # burst equals the limit. Peers move 16 KiB blocks and rqbit errors on a
  # block larger than the burst instead of waiting, so below 16 KiB/s a
  # download loops through peer reconnects and uploads stop.
  @min_rate_limit_kib 16
  @max_rate_limit_kib div(4_294_967_295, 1024)

  @doc "The smallest rate limit, in KiB/s, rqbit can transfer under."
  @spec min_rate_limit_kib() :: pos_integer()
  def min_rate_limit_kib, do: @min_rate_limit_kib

  @doc "The largest rate limit, in KiB/s, rqbit accepts."
  @spec max_rate_limit_kib() :: pos_integer()
  def max_rate_limit_kib, do: @max_rate_limit_kib

  @doc "The single field-to-environment-variable table."
  @spec env_vars() :: [{atom(), String.t()}]
  def env_vars, do: @env_vars

  def changeset(schema, attrs) do
    schema
    |> cast(attrs, Keyword.keys(@env_vars))
    |> validate_number(:listen_port, greater_than_or_equal_to: 1, less_than_or_equal_to: 65_535)
    |> validate_number(:api_port, greater_than_or_equal_to: 1, less_than_or_equal_to: 65_535)
    |> validate_number(:min_free_space_gb, greater_than_or_equal_to: 0)
    |> validate_number(:priority, greater_than_or_equal_to: 1)
    |> validate_number(:seed_ratio, greater_than_or_equal_to: 0)
    |> validate_number(:seed_time, greater_than_or_equal_to: 0)
    |> validate_inclusion(:seed_goal_action, @seed_goal_actions)
    |> validate_rate_limits()
  end

  @doc "Validates both rate limits against `min_rate_limit_kib/0`..`max_rate_limit_kib/0`."
  @spec validate_rate_limits(Ecto.Changeset.t()) :: Ecto.Changeset.t()
  def validate_rate_limits(changeset) do
    for field <- [:download_limit_kib, :upload_limit_kib], reduce: changeset do
      changeset ->
        validate_number(changeset, field,
          greater_than_or_equal_to: @min_rate_limit_kib,
          less_than_or_equal_to: @max_rate_limit_kib
        )
    end
  end
end
