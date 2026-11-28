defmodule Mydia.Settings.ConfigSetting do
  @moduledoc """
  Schema for general application configuration settings stored in the database.

  ## Configuration Precedence

  ConfigSetting records are part of the 4-layer configuration system:
  1. Environment variables (highest priority)
  2. **Database/UI settings (this schema)** - Overrides YAML config
  3. YAML configuration file
  4. Schema defaults (lowest priority)

  This allows administrators to configure the application through the UI while
  still allowing environment variables to override for deployment-specific needs.

  ## Key Format

  Configuration keys use dot notation to represent nested configuration paths:
  - `"server.port"` → `config.server.port`
  - `"auth.local_enabled"` → `config.auth.local_enabled`
  - `"media.movies_path"` → `config.media.movies_path`

  ## Value Parsing

  Values are stored as strings and automatically parsed based on type:
  - Integers: `"8080"` → `8080`
  - Booleans: `"true"` → `true`, `"false"` → `false`
  - Strings: `"example.com"` → `"example.com"`

  ## Examples

      # Create a config setting to override the server port
      %ConfigSetting{
        key: "server.port",
        value: "8080",
        category: :server,
        description: "Web server port"
      }

      # Create a config setting to enable OIDC authentication
      %ConfigSetting{
        key: "auth.oidc_enabled",
        value: "true",
        category: :auth,
        description: "Enable OIDC authentication"
      }
  """
  use Ecto.Schema
  import Ecto.Changeset

  alias Mydia.Config.Schema.Paths

  @primary_key {:id, :binary_id, autogenerate: true}
  @foreign_key_type :binary_id

  @type t :: %__MODULE__{
          id: binary(),
          key: String.t() | nil,
          value: String.t() | nil,
          category: atom() | nil,
          description: String.t() | nil,
          updated_by: Mydia.Accounts.User.t() | nil | Ecto.Association.NotLoaded.t(),
          updated_by_id: binary() | nil,
          inserted_at: DateTime.t(),
          updated_at: DateTime.t()
        }

  @categories [
    :server,
    :auth,
    :media,
    :metadata,
    :ui,
    :downloads,
    :streaming,
    :notifications,
    :crash_reporting,
    :feedback,
    :general,
    :flaresolverr,
    :proxy,
    :built_in_torrent,
    :vpn,
    :remote_access,
    :cardigann
  ]

  schema "config_settings" do
    field :key, :string
    field :value, :string
    field :category, Ecto.Enum, values: @categories
    field :description, :string

    belongs_to :updated_by, Mydia.Accounts.User

    timestamps(type: :utc_datetime)
  end

  @doc """
  Changeset for creating or updating a config setting.
  """
  def changeset(config_setting, attrs) do
    config_setting
    |> cast(attrs, [:key, :value, :category, :description, :updated_by_id])
    # `cast/3` defaults to `empty_values: [""]`, so "" is dropped from the
    # changes and replaced by the field's own default: a cleared row holds
    # NULL, never the "" the schema documents. A second, scoped cast makes ""
    # a real value for :value alone. `Mydia.Config.Schema` needed the same fix
    # for the same reason; see `validate_subtitle_language/1`'s neighbours
    # there.
    #
    # "" and nil both mean unset to `Paths.cast_value/2`, so a reader sees no
    # difference between a row cleared this way and one that never had a value.
    |> cast(attrs, [:value], empty_values: [])
    |> validate_required([:key, :category])
    |> validate_inclusion(:category, @categories)
    |> validate_known_key()
    |> validate_value_type()
    |> unique_constraint(:key)
    |> foreign_key_constraint(:updated_by_id)
  end

  # A key outside both populations names nothing. Merged, it was built into the
  # config map and then dropped by Mydia.Config.Schema.changeset/2 ignoring the
  # unknown field, so the operator saw a saved setting that never applied.
  defp validate_known_key(changeset) do
    validate_change(changeset, :key, fn :key, key ->
      if Paths.known?(key) do
        []
      else
        [key: "is not a known configuration key"]
      end
    end)
  end

  # validate_known_key/1 is built on validate_change/3, which Ecto skips
  # whenever :key is absent from this changeset's changes — the case on a
  # value-only update (e.g. the API's PATCH endpoint, which only ever sends
  # :value and :description) against a row whose existing key predates this
  # validation. Re-check known?/1 unconditionally here so an unknown key is
  # always caught and always blamed on :key, rather than surfacing as a
  # :value error from the cast_overlay/2 call below. Only overlay rows are
  # typed beyond that; a direct-lookup row's reader parses its own value.
  # Skipped entirely when :key already has an error, so one bad row produces
  # one error rather than two.
  defp validate_value_type(%Ecto.Changeset{errors: errors} = changeset) do
    key = get_field(changeset, :key)

    cond do
      Keyword.has_key?(errors, :key) ->
        changeset

      key == nil ->
        changeset

      not Paths.known?(key) ->
        add_error(changeset, :key, "is not a known configuration key")

      Paths.direct?(key) ->
        changeset

      true ->
        case Paths.cast_overlay(key, get_field(changeset, :value)) do
          {:error, reason} -> add_error(changeset, :value, reason)
          _ -> changeset
        end
    end
  end
end
