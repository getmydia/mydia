defmodule Mydia.Downloads.BuiltIn.Status do
  @moduledoc """
  The built-in torrent client's state: engine, the static listen port the
  engine started on by itself, and free disk space. The VPN's state is
  `Mydia.Vpn.Status`.

  Every change is broadcast so the admin page updates live. The `Rqbit`
  adapter and `ClientHealth` read `blocking_reason/1`, so a stopped engine
  surfaces as a named reason instead of a connection timeout.
  """

  use Agent

  @topic "built_in_torrent:status"

  # `disk` is written by `SpaceGuard`: `:ok`, or `{:low, %{free: _, reserve: _}}`
  # with both sizes formatted for display. It never blocks the client.
  defstruct engine: :starting, port: nil, disk: :ok, warnings: [], topic: @topic

  @type t :: %__MODULE__{}

  def topic, do: @topic

  # opts: :name, :warnings (Config.warnings, shown on the admin panel) and :topic
  # (the PubSub topic broadcasts go to; tests pass a unique one so async tests
  # do not hear each other).
  def start_link(opts) do
    name = Keyword.get(opts, :name, __MODULE__)
    warnings = Keyword.get(opts, :warnings, [])
    topic = Keyword.get(opts, :topic, @topic)
    Agent.start_link(fn -> %__MODULE__{warnings: warnings, topic: topic} end, name: name)
  end

  def child_spec(opts) do
    %{id: Keyword.get(opts, :name, __MODULE__), start: {__MODULE__, :start_link, [opts]}}
  end

  @spec get(GenServer.server()) :: t()
  def get(server \\ __MODULE__), do: Agent.get(server, & &1)

  @spec put(GenServer.server(), :engine | :port | :disk | :warnings, term()) :: :ok
  # Broadcasts from inside the Agent, so subscribers receive updates in the
  # order they were applied even when several processes write at once.
  def put(server \\ __MODULE__, part, value) do
    Agent.update(server, fn status ->
      status = Map.put(status, part, value)
      Phoenix.PubSub.broadcast(Mydia.PubSub, status.topic, {:built_in_status, status})
      status
    end)
  end

  @spec blocking_reason(t()) :: nil | term()
  def blocking_reason(%__MODULE__{engine: :running}), do: nil
  def blocking_reason(%__MODULE__{engine: {:stopped, reason}}), do: reason
  def blocking_reason(%__MODULE__{engine: {:crashed, reason, _}}), do: reason
  def blocking_reason(%__MODULE__{engine: :disabled}), do: :engine_disabled
  def blocking_reason(%__MODULE__{}), do: :engine_starting

  @spec describe(term()) :: String.t()
  def describe({:reserved_name_taken}),
    do:
      "Another download client is named \"Built-in\", a name reserved for the built-in torrent client, so the built-in client was not enabled. Rename that client (Admin, Download Clients, or its DOWNLOAD_CLIENT_<N>_NAME), then save the built-in client's settings again."

  def describe({:tunneled_low_port, port, api_port}),
    do:
      "With torrents going through the VPN, the built-in client's ports must be 1024 or higher (listen port #{port}, API port #{api_port}), so it was not started. Change any port below 1024, or stop sending torrents through the VPN."

  def describe({:invalid_port, value}),
    do: "MYDIA_TORRENT_PORT is #{inspect(value)}, not a port number. Using 51413."

  def describe({:invalid_api_port, value}),
    do: "MYDIA_TORRENT_API_PORT is #{inspect(value)}, not a port number. Using 3030."

  def describe({:invalid_min_free_space, value}),
    do:
      "MYDIA_TORRENT_MIN_FREE_SPACE_GB is #{inspect(value)}, not a whole number of gigabytes. Using the saved setting or 5."

  def describe({:invalid_priority, value}),
    do:
      "MYDIA_TORRENT_PRIORITY is #{inspect(value)}, not a whole number of 1 or more. Using the saved setting or 10."

  def describe({:invalid_download_limit, value}),
    do: rate_limit_description("MYDIA_TORRENT_DOWNLOAD_LIMIT", value)

  def describe({:invalid_upload_limit, value}),
    do: rate_limit_description("MYDIA_TORRENT_UPLOAD_LIMIT", value)

  def describe({:invalid_enabled, value}),
    do:
      "MYDIA_TORRENT_ENABLED is #{inspect(value)}, which is neither true nor false. Ignoring it and deciding automatically."

  def describe({:engine_exit, code}), do: "The torrent engine exited with code #{code}."
  def describe(:engine_starting), do: "The torrent engine is starting."
  def describe(:engine_disabled), do: "The built-in torrent client is disabled."

  def describe({:low_disk, %{free: free, reserve: reserve}}),
    do:
      "The download volume is low on space (#{free} free, #{reserve} kept free). Downloads are paused until space frees up."

  def describe(:rqbit_not_found),
    do: "The rqbit binary is missing from this installation."

  def describe({:spawn_failed, message}),
    do:
      "The rqbit binary could not be started (#{message}). Check that it is installed and executable."

  def describe({:path_unwritable, path, reason, variable}),
    do:
      "Cannot write to #{path} (#{:file.format_error(reason)}). Make it writable, or set #{variable} to a writable directory."

  def describe({:start_failed, reason}),
    do:
      "The built-in torrent client failed to start (#{start_failure(reason)}). Mydia retries automatically; saving its settings again retries at once."

  # The engine is stopped with the VPN's reason while torrents are tunneled.
  def describe(other),
    do:
      Mydia.Vpn.Status.describe_known(other) ||
        "Built-in torrent client error: #{inspect(other)}"

  # Peels the supervisor's wrapping off down to the child that failed.
  defp start_failure({:shutdown, {:failed_to_start_child, child, reason}}),
    do: "#{inspect(child)}: #{start_failure(reason)}"

  defp start_failure(reason), do: inspect(reason)

  defp rate_limit_description(var, value) do
    min = Mydia.Config.Schema.BuiltInTorrent.min_rate_limit_kib()
    max = Mydia.Config.Schema.BuiltInTorrent.max_rate_limit_kib()

    "#{var} is #{inspect(value)}, not a whole number of KiB/s from #{min} to #{max}. Ignoring it."
  end
end
