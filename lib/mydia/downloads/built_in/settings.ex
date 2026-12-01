defmodule Mydia.Downloads.BuiltIn.Settings do
  @moduledoc """
  The admin form's API for the built-in torrent client.

  Values live in `config_settings` under `built_in_torrent.<field>`. The VPN
  has its own form (`Mydia.Vpn.Settings`); `through_vpn` here only chooses
  whether the client's traffic uses it. Values are layered by
  `Mydia.Config.Loader`: an environment variable wins over a saved row, which
  wins over the default. A field whose variable is set is read-only: it is
  skipped by validation and never written.

  `save/2` writes the rows and reloads the config in one transaction (see
  `Mydia.Config.FormSupport`), so a reload that fails leaves no row behind. It
  does not touch the running client; `BuiltIn.Manager` applies the reloaded
  config.

  Values are stored as the strings `Mydia.Config.Schema.Paths.cast_overlay/2`
  casts back: `"true"`/`"false"`, decimal integers and decimal floats. A blank
  text field deletes its row (back to the default) and `enabled = "automatic"`
  deletes its row.
  """

  import Ecto.Changeset
  import Ecto.Query, only: [from: 2]

  alias Mydia.Config.FormSupport
  alias Mydia.Config.Loader
  alias Mydia.Config.Schema.BuiltInTorrent
  alias Mydia.Downloads.BuiltIn
  alias Mydia.Downloads.BuiltIn.Config
  alias Mydia.Downloads.Download
  alias Mydia.Repo
  alias Mydia.Settings

  @env_vars BuiltInTorrent.env_vars()
  @fields Keyword.keys(@env_vars)

  @booleans [:through_vpn]
  @integers [
    :listen_port,
    :api_port,
    :min_free_space_gb,
    :download_limit_kib,
    :upload_limit_kib,
    :seed_time,
    :priority
  ]
  @floats [:seed_ratio]
  @enabled_choices ["automatic", "true", "false"]
  @text_fields @fields -- (@booleans ++ @integers ++ @floats ++ [:enabled, :seed_goal_action])

  @types (for field <- @fields, into: %{} do
            type =
              cond do
                field in @booleans -> :boolean
                field in @integers -> :integer
                field in @floats -> :float
                true -> :string
              end

            {field, type}
          end)

  @form %FormSupport{
    env_vars: @env_vars,
    secret_fields: [],
    key: &__MODULE__.setting_key/1,
    category: :built_in_torrent
  }

  @type getenv :: (String.t() -> String.t() | nil)

  @doc "The form fields."
  @spec fields() :: [atom()]
  def fields, do: @fields

  @doc "The environment variable that sets a form field."
  @spec env_var(atom()) :: String.t()
  def env_var(field), do: Keyword.fetch!(@env_vars, field)

  @doc false
  def setting_key(field), do: "built_in_torrent.#{field}"

  @doc """
  Validates form params against the current layered section.

  Returns a changeset with action `:validate`. `current` supplies the values
  of fields the params leave out. Options: `:getenv`.
  """
  @spec form_changeset(map(), BuiltInTorrent.t(), keyword()) :: Ecto.Changeset.t()
  def form_changeset(params, %BuiltInTorrent{} = current, opts \\ []),
    do: build_changeset(params, current, opts)

  defp build_changeset(params, current, opts) do
    getenv = Keyword.get(opts, :getenv, &System.get_env/1)
    locked = FormSupport.locked_fields(@form, getenv)
    params = FormSupport.take_params(@form, params, locked)

    {current_data(current), @types}
    |> cast(params, @fields -- locked)
    |> validate_inclusion(:enabled, @enabled_choices)
    |> validate_inclusion(:seed_goal_action, BuiltInTorrent.seed_goal_actions())
    |> validate_number(:seed_ratio, greater_than_or_equal_to: 0)
    |> validate_number(:seed_time, greater_than_or_equal_to: 0)
    |> validate_number(:listen_port, greater_than_or_equal_to: 1, less_than_or_equal_to: 65_535)
    |> validate_number(:api_port, greater_than_or_equal_to: 1, less_than_or_equal_to: 65_535)
    |> validate_number(:min_free_space_gb, greater_than_or_equal_to: 0)
    |> validate_number(:priority, greater_than_or_equal_to: 1)
    |> BuiltInTorrent.validate_rate_limits()
    |> FormSupport.validate_single_line(@text_fields -- locked)
    |> Map.put(:action, :validate)
  end

  @doc """
  Validates and saves form params, then reloads the runtime config.

  Options: `:getenv`, `:reload` (default `Loader.reload/0`), `:updated_by_id`
  and `:current` (the section to validate against, default the runtime
  config's).
  """
  @spec save(map(), keyword()) :: :ok | {:error, Ecto.Changeset.t()}
  def save(params, opts \\ []) do
    getenv = Keyword.get(opts, :getenv, &System.get_env/1)
    reload = Keyword.get(opts, :reload, &Loader.reload/0)
    current = Keyword.get_lazy(opts, :current, &current_section/0)
    changeset = build_changeset(params, current, getenv: getenv)

    if changeset.valid? do
      FormSupport.persist(
        @form,
        changeset,
        Map.take(current, @fields),
        opts[:updated_by_id],
        reload
      )
    else
      {:error, changeset}
    end
  end

  @doc "Where each field's effective value comes from."
  @spec sources(getenv()) :: %{atom() => :env | :database | :default}
  def sources(getenv \\ &System.get_env/1), do: FormSupport.sources(@form, getenv)

  @doc """
  Downloads the built-in client is still working on.

  Counts rows for the built-in client with no `completed_at` and still present
  in the client (`client_removed_at` is nil). Download status is derived from
  the client at runtime, so there is no failed or cancelled column to exclude.
  """
  @spec active_download_count() :: non_neg_integer()
  def active_download_count do
    name = BuiltIn.name()

    Repo.one(
      from d in Download,
        where: d.download_client == ^name and is_nil(d.completed_at),
        where: is_nil(d.client_removed_at),
        select: count(d.id)
    )
  end

  @doc """
  Why the client is off: `:name_taken` (another client holds the reserved
  name), `:env` (the environment variable), `:ui` (a saved choice),
  `:rqbit_missing` (the default rule, with no other client but no `rqbit` on
  the PATH) or `:automatic` (the default rule, another client configured).
  `{:start_failed, reason}` means it should run but its last start failed
  (`BuiltIn.Manager` retries it). `{:tunneled_low_port, port, api_port}`
  means it should run through the VPN but a port is below 1024. Accepts a nil
  config. The second argument is a getenv function, or a map from
  `sources/1` already read by the caller.
  """
  @spec off_reason(Config.t() | nil, getenv() | map()) ::
          :env
          | :ui
          | :automatic
          | :rqbit_missing
          | :name_taken
          | {:start_failed, term()}
          | {:tunneled_low_port, pos_integer(), pos_integer()}
  def off_reason(config, getenv_or_sources \\ &System.get_env/1)

  def off_reason(config, getenv) when is_function(getenv, 1),
    do: off_reason(config, sources(getenv))

  def off_reason(%Config{warnings: warnings} = config, sources) when is_map(sources) do
    start_failed = Enum.find(warnings, &match?({:start_failed, _}, &1))
    low_port = Enum.find(warnings, &match?({:tunneled_low_port, _, _}, &1))

    cond do
      start_failed -> start_failed
      {:reserved_name_taken} in warnings -> :name_taken
      low_port -> low_port
      config.rqbit_missing? and sources.enabled == :default -> :rqbit_missing
      true -> source_reason(sources)
    end
  end

  def off_reason(_config, sources) when is_map(sources), do: source_reason(sources)

  defp source_reason(sources) do
    case sources.enabled do
      :env -> :env
      :database -> :ui
      :default -> :automatic
    end
  end

  @doc """
  Whether saving `params` would stop work in progress, so the form asks first. `running` is the config of the running
  client (nil when none runs, which makes nothing disruptive).

    * `{:disable, count}` when `enabled` resolves to off while `count`
      built-in downloads are active. `"false"` is off; `"automatic"` is
      resolved with `Config.from_runtime/4`'s rule against the running
      section, the configured clients and the environment.

    * `:through_vpn_off` when `through_vpn` is `"false"` while the running
      engine's torrents are tunneled and the VPN is on: torrents then connect
      from the server's own address, and the VPN and the engine restart.

  Options (tests): `:vpn_on?` (default: whether `Mydia.Vpn.config/0` is
  enabled), `:clients` (`{types, name_taken?}` or `:unknown`, default
  `Manager.configured_clients/0`), `:env` (default `System.get_env/0`) and
  `:find_executable` / `:file_exists?`, passed to `Config.from_runtime/4`.
  """
  @spec disruptive_change(map(), Config.t() | nil, keyword()) ::
          nil | {:disable, pos_integer()} | :through_vpn_off
  def disruptive_change(params, running, opts \\ [])

  def disruptive_change(_params, nil, _opts), do: nil

  def disruptive_change(params, %Config{} = running, opts) do
    params = Map.new(params, fn {k, v} -> {to_string(k), v} end)

    cond do
      turns_off?(params["enabled"], running, opts) ->
        case active_download_count() do
          0 -> nil
          count -> {:disable, count}
        end

      params["through_vpn"] == "false" and running.tunnel? and vpn_on?(opts) ->
        :through_vpn_off

      true ->
        nil
    end
  end

  defp vpn_on?(opts) do
    Keyword.get_lazy(opts, :vpn_on?, fn ->
      match?(%Mydia.Vpn.Config{enabled?: true}, Mydia.Vpn.config())
    end)
  end

  defp turns_off?("false", _running, _opts), do: true

  defp turns_off?("automatic", running, opts) do
    {types, _name_taken?} =
      case Keyword.get_lazy(opts, :clients, &BuiltIn.Manager.configured_clients/0) do
        :unknown -> {:unknown, false}
        summary -> summary
      end

    env = Keyword.get_lazy(opts, :env, &System.get_env/0)
    section = %BuiltInTorrent{enabled: nil, state_path: running.state_dir}
    config_opts = Keyword.take(opts, [:find_executable, :file_exists?])

    not Config.from_runtime(section, env, types, config_opts).enabled?
  end

  defp turns_off?(_enabled, _running, _opts), do: false

  ## Changeset

  defp current_section, do: Settings.get_runtime_config().built_in_torrent

  defp current_data(current) do
    data = Map.take(current, @fields)
    %{data | enabled: enabled_choice(data.enabled)}
  end

  defp enabled_choice(nil), do: "automatic"
  defp enabled_choice(value), do: to_string(value)
end
