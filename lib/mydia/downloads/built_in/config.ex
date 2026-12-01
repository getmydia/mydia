defmodule Mydia.Downloads.BuiltIn.Config do
  @moduledoc """
  Builds the built-in torrent client's settings from the layered runtime
  config section (`Mydia.Config.Schema.BuiltInTorrent`).

  Pure: callers pass the section, the environment and the types of the other
  configured download clients, so tests never touch global env. Values come
  from the section; the environment is read only for warnings.

  The VPN itself is `Mydia.Vpn.Config`. This config only records whether
  torrents go through it (`tunnel?`) and on which interface.
  """

  alias Mydia.Config.Schema.BuiltInTorrent
  alias Mydia.Vpn.Config, as: VpnConfig

  # Written to the state directory once the client is on, so a later boot
  # keeps it on after the user adds clients of their own.
  @marker "enabled"

  @default_port 51413
  @default_api_port 3030
  # A tunneled rqbit runs in the VPN's network namespace with every
  # capability dropped (vpn-exec), and that namespace keeps the kernel's
  # unprivileged port floor, which only a /proc/sys write (a mount, in a
  # container) could lower. So its ports must be at least this.
  @first_unprivileged_port 1024
  @default_min_free_space_gb 5
  @default_priority 10
  # `min_free_space_gb` is decimal gigabytes, like `DiskSpace.format_gb/1`.
  @gb 1_000_000_000
  @default_download_path "/data/downloads"
  @default_state_dir "/config/rqbit"

  @truthy ~w(true 1 yes on)
  @falsy ~w(false 0 no off)

  # Inherited variables a child process must never see: the VPN credentials
  # and Mydia's own secrets. Matched by name so new secrets are covered too.
  @secret_names ~w(SECRET_KEY_BASE DATABASE_URL GUARDIAN_SECRET_KEY)

  # Seeding targets and the priority are read by Mydia, never by the engine, so
  # changing one needs no restart. Speed limits are engine flags and do.
  @live_keys [:seed_ratio, :seed_time, :seed_goal_action, :priority]
  @secret_fragments ~w(SECRET PASSWORD TOKEN)

  @type t :: %__MODULE__{
          enabled?: boolean(),
          explicit: boolean() | nil,
          rqbit_missing?: boolean(),
          download_path: String.t(),
          port: pos_integer(),
          api_port: pos_integer(),
          min_free_space_bytes: non_neg_integer(),
          priority: pos_integer(),
          download_limit_bps: pos_integer() | nil,
          upload_limit_bps: pos_integer() | nil,
          tunnel?: boolean(),
          vpn_interface: String.t() | nil,
          seed_ratio: float() | nil,
          seed_time: non_neg_integer() | nil,
          seed_goal_action: :pause | :remove,
          state_dir: String.t(),
          warnings: [term()]
        }

  defstruct enabled?: false,
            explicit: nil,
            rqbit_missing?: false,
            download_path: @default_download_path,
            port: @default_port,
            api_port: @default_api_port,
            min_free_space_bytes: @default_min_free_space_gb * @gb,
            priority: @default_priority,
            download_limit_bps: nil,
            upload_limit_bps: nil,
            tunnel?: false,
            vpn_interface: nil,
            seed_ratio: nil,
            seed_time: nil,
            seed_goal_action: :pause,
            state_dir: @default_state_dir,
            warnings: []

  @doc """
  Decides whether the built-in client runs. With `enabled` nil in the
  section, it turns on for a new install, one with no other download client
  of any kind (`other_client_types == []`) and `rqbit` on the PATH, and the
  manager then records that in the state directory (`marker_path/1`). A
  recorded install stays on whatever clients are added later, until `enabled`
  is false. An existing install with clients of its own stays off unless
  `enabled` is true.

  `other_client_types` is `:unknown` when the configured clients could not be
  read, which never turns a new install on.

  Options:

    * `:vpn` (default nil) is the VPN's `Mydia.Vpn.Config`. With the VPN
      enabled and `tunnel_torrents?`, the client is `tunnel?` and binds to the
      VPN's interface.

    * `:find_executable` (default `System.find_executable/1`) locates `rqbit`.
      Installs without it (bare releases, the NixOS module) stay off unless
      `enabled` is true.
    * `:file_exists?` (default `File.regular?/1`) checks the marker.
    * `:name_taken` (default `false`) says some other configured client,
      enabled or not, already uses the built-in client's reserved name.
      Clients are looked up by name, so the two cannot coexist: the built-in
      client stays off, even with `enabled: true`, and a
      `{:reserved_name_taken}` warning is recorded.

  With torrents going through the VPN, a listen or API port below 1024 keeps
  the client off with a `{:tunneled_low_port, port, api_port}` warning
  instead of letting rqbit fail to bind in a restart loop. A direct client
  keeps whatever ports it is given.
  """
  @spec from_runtime(
          BuiltInTorrent.t(),
          %{String.t() => String.t()},
          [atom()] | :unknown,
          keyword()
        ) :: t()
  def from_runtime(%BuiltInTorrent{} = section, env, other_client_types, opts \\ []) do
    name_taken? = Keyword.get(opts, :name_taken, false)
    state_dir = blank_to_nil(section.state_path) || @default_state_dir
    wanted? = wanted?(section.enabled, state_dir, other_client_types, opts)
    name_warnings = name_warnings(wanted?, name_taken?)
    tunnel = tunnel_interface(Keyword.get(opts, :vpn))
    {port, api_port} = ports(section)
    low_port_warnings = low_port_warnings(wanted?, tunnel, port, api_port)

    %__MODULE__{
      enabled?: wanted? and name_warnings == [] and low_port_warnings == [],
      explicit: section.enabled,
      rqbit_missing?: rqbit_missing?(section.enabled, wanted?, other_client_types),
      download_path: download_path(section),
      state_dir: state_dir,
      port: port,
      api_port: api_port,
      min_free_space_bytes: min_free_space_bytes(section),
      priority: priority(section.priority),
      download_limit_bps: kib_to_bps(section.download_limit_kib),
      upload_limit_bps: kib_to_bps(section.upload_limit_kib),
      tunnel?: tunnel != nil,
      vpn_interface: tunnel,
      seed_ratio: section.seed_ratio,
      seed_time: section.seed_time,
      seed_goal_action: seed_goal_action(section.seed_goal_action),
      warnings:
        enabled_warnings(env["MYDIA_TORRENT_ENABLED"]) ++
          name_warnings ++
          low_port_warnings ++
          port_warnings(env["MYDIA_TORRENT_PORT"], :invalid_port) ++
          port_warnings(env["MYDIA_TORRENT_API_PORT"], :invalid_api_port) ++
          reserve_warnings(env["MYDIA_TORRENT_MIN_FREE_SPACE_GB"]) ++
          priority_warnings(env["MYDIA_TORRENT_PRIORITY"]) ++
          rate_limit_warnings(env["MYDIA_TORRENT_DOWNLOAD_LIMIT"], :invalid_download_limit) ++
          rate_limit_warnings(env["MYDIA_TORRENT_UPLOAD_LIMIT"], :invalid_upload_limit)
    }
  end

  # The client stays off while its reserved name is taken, warning only when
  # it would otherwise run.
  defp name_warnings(true = _wanted?, true = _name_taken?), do: [{:reserved_name_taken}]
  defp name_warnings(_wanted?, _name_taken?), do: []

  # A wanted, tunneled client with a port below 1024 stays off with a warning.
  defp low_port_warnings(true = _wanted?, tunnel, port, api_port)
       when tunnel != nil and min(port, api_port) < @first_unprivileged_port,
       do: [{:tunneled_low_port, port, api_port}]

  defp low_port_warnings(_wanted?, _tunnel, _port, _api_port), do: []

  defp ports(section),
    do: {section.listen_port || @default_port, section.api_port || @default_api_port}

  defp download_path(section), do: blank_to_nil(section.download_path) || @default_download_path

  defp min_free_space_bytes(section),
    do: (section.min_free_space_gb || @default_min_free_space_gb) * @gb

  @doc """
  What `BuiltIn.Manager` compares to decide whether a reload needs a restart:
  the config minus `warnings`, the seeding fields and the priority (read by
  Mydia, not by the engine), the disk reserve (`min_free_space_bytes`; the
  disk guard reads it live, the engine never does). The VPN's own settings
  are not in it: only whether torrents are tunneled, and on which interface,
  reach the client.
  """
  @spec restart_key(t()) :: map()
  def restart_key(%__MODULE__{} = config) do
    config
    |> Map.from_struct()
    |> Map.drop([:warnings, :min_free_space_bytes | @live_keys])
  end

  @doc """
  The `{name, false}` entries that unset every secret in `env` for a child
  process opened with `Port.open/2`'s `:env` option.
  """
  @spec child_env_unset(%{String.t() => String.t()}) :: [{String.t(), false}]
  def child_env_unset(env) do
    for {name, _value} <- env, secret_name?(name), do: {name, false}
  end

  defp secret_name?(name) do
    String.starts_with?(name, "MYDIA_VPN_") or name in @secret_names or
      String.ends_with?(name, "_KEY") or String.contains?(name, @secret_fragments)
  end

  # The section already holds the resolved value; the raw string is re-read
  # only to tell the user an unrecognised one was ignored.
  defp enabled_warnings(nil), do: []

  defp enabled_warnings(value) do
    normalized = value |> String.trim() |> String.downcase()

    if normalized == "" or normalized in @truthy or normalized in @falsy,
      do: [],
      else: [{:invalid_enabled, value}]
  end

  @doc "Where `BuiltIn.Manager` records that this install runs the built-in client."
  @spec marker_path(t()) :: Path.t()
  def marker_path(%__MODULE__{state_dir: state_dir}), do: Path.join(state_dir, @marker)

  # Whether the client should run, before the reserved-name check.
  defp wanted?(nil, state_dir, other_client_types, opts) do
    finder = Keyword.get(opts, :find_executable, &System.find_executable/1)
    exists? = Keyword.get(opts, :file_exists?, &File.regular?/1)
    exists?.(Path.join(state_dir, @marker)) or new_install?(other_client_types, finder)
  end

  defp wanted?(explicit, _state_dir, _other_client_types, _opts), do: explicit

  # Automatic, not recorded and no other client: the only thing keeping a new
  # install off is rqbit missing from the PATH.
  defp rqbit_missing?(nil = _explicit, false = _wanted?, []), do: true
  defp rqbit_missing?(_explicit, _wanted?, _other_client_types), do: false

  defp tunnel_interface(%VpnConfig{enabled?: true, tunnel_torrents?: true, interface: iface}),
    do: iface

  defp tunnel_interface(_vpn_off_or_direct), do: nil

  defp new_install?([], finder), do: finder.("rqbit") != nil
  defp new_install?(_types_or_unknown, _finder), do: false

  defp port_warnings(value, warning) do
    case blank_to_nil(value) do
      nil ->
        []

      value ->
        case Integer.parse(String.trim(value)) do
          {port, ""} when port in 1..65_535 -> []
          _ -> [{warning, value}]
        end
    end
  end

  # The env loader drops anything but a whole number >= 0.
  defp priority_warnings(value) do
    case blank_to_nil(value) do
      nil ->
        []

      value ->
        case Integer.parse(String.trim(value)) do
          {priority, ""} when priority >= 1 -> []
          _ -> [{:invalid_priority, value}]
        end
    end
  end

  defp reserve_warnings(value) do
    case blank_to_nil(value) do
      nil ->
        []

      value ->
        case Integer.parse(String.trim(value)) do
          {gb, ""} when gb >= 0 -> []
          _ -> [{:invalid_min_free_space, value}]
        end
    end
  end

  defp rate_limit_warnings(value, warning) do
    min = BuiltInTorrent.min_rate_limit_kib()
    max = BuiltInTorrent.max_rate_limit_kib()

    case blank_to_nil(value) do
      nil ->
        []

      value ->
        case Integer.parse(String.trim(value)) do
          {kib, ""} when kib >= min and kib <= max -> []
          _ -> [{warning, value}]
        end
    end
  end

  defp kib_to_bps(nil), do: nil
  defp kib_to_bps(kib) when is_integer(kib), do: kib * 1024

  defp priority(priority) when is_integer(priority), do: priority
  defp priority(_unset), do: @default_priority

  defp seed_goal_action("remove"), do: :remove
  defp seed_goal_action(_other), do: :pause

  defp blank_to_nil(nil), do: nil
  defp blank_to_nil(value), do: if(String.trim(value) == "", do: nil, else: value)
end
