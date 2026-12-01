defmodule Mydia.Vpn.Status do
  @moduledoc """
  The built-in VPN's state, written by `Mydia.Vpn.Gate`:

    * `vpn`: `:off`, `:connecting`,
      `{:up, %{provider, public_ip, tunnel_ip, netns}}` or `{:down, reason}`.
      Up means gluetun reports the tunnel running with readable addresses;
      whether traffic may use it is `leak`. `netns` identifies the VPN's
      network namespace, so the engine restarts rqbit when it is rebuilt.
    * `port`: the torrent listen port the gate chose, nil until it chose one
      or while torrents are not tunneled. `{:forwarded, n, since}`,
      `{:static, n}` or `{:failed, reason, last}`.
    * `leak`: one result per side of the leak check (`Mydia.Vpn.LeakCheck`),
      `%{torrent: _, proxy: _}`, each `:pending` (not checked on this tunnel
      yet), `:ok`, `:skipped` (the torrent side, while torrents are not
      tunneled) or `{:error, reason}`. The proxy side may also be
      `{:ok, :direct_unreachable}`: passed, verified against the VPN's public
      address only because Mydia's own request to the relay got no answer.
    * `warnings`: config warnings, shown on the admin panel.

  Every change is broadcast on `topic/0` as `{:vpn_status, %Mydia.Vpn.Status{}}`.
  """

  use Agent

  @topic "vpn:status"
  @pending %{torrent: :pending, proxy: :pending}

  defstruct vpn: :off, port: nil, leak: @pending, warnings: [], topic: @topic

  @type side :: :pending | :ok | {:ok, :direct_unreachable} | :skipped | {:error, term()}
  @type t :: %__MODULE__{
          vpn: :off | :connecting | {:up, map()} | {:down, term()},
          port: nil | tuple(),
          leak: %{torrent: side(), proxy: side()},
          warnings: [term()],
          topic: String.t()
        }

  def topic, do: @topic

  @doc "The leak part before any check ran on the current tunnel."
  def pending_leak, do: @pending

  # opts: :name, :warnings and :topic (tests pass a unique one so async tests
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

  @spec put(GenServer.server(), :vpn | :port | :leak | :warnings, term()) :: :ok
  def put(server \\ __MODULE__, part, value), do: merge(server, %{part => value})

  @doc """
  Writes several parts in one update and one broadcast, so a subscriber never
  sees the tunnel up next to the previous tunnel's leak results. Broadcasts
  from inside the Agent, so subscribers receive updates in the order they were
  applied.
  """
  @spec merge(GenServer.server(), map()) :: :ok
  def merge(server \\ __MODULE__, parts) do
    Agent.update(server, fn status ->
      status = struct!(status, parts)
      Phoenix.PubSub.broadcast(Mydia.PubSub, status.topic, {:vpn_status, status})
      status
    end)
  end

  @doc """
  Why the VPN is not fully working, or nil: the tunnel's own state first, then
  a failed leak check side, torrent before proxy. `:off` is nil (no VPN, nothing
  to report).
  """
  @spec blocking_reason(t()) :: nil | term()
  def blocking_reason(%__MODULE__{} = status) do
    tunnel_reason(status) || side_reason(status.leak.torrent) || side_reason(status.leak.proxy)
  end

  @doc "Why torrents may not use the tunnel right now, or nil."
  @spec torrent_blocking_reason(t()) :: nil | term()
  def torrent_blocking_reason(%__MODULE__{vpn: :off}), do: :vpn_connecting

  def torrent_blocking_reason(%__MODULE__{} = status),
    do: tunnel_reason(status) || side_blocking(status.leak.torrent)

  @doc "Why requests may not use gluetun's proxy right now, or nil."
  @spec proxy_blocking_reason(t()) :: nil | term()
  def proxy_blocking_reason(%__MODULE__{vpn: :off}), do: :vpn_connecting

  def proxy_blocking_reason(%__MODULE__{} = status),
    do: tunnel_reason(status) || side_blocking(status.leak.proxy)

  @doc "Whether the proxy may carry requests: the tunnel up and its leak check passed."
  @spec proxy_ready?(t()) :: boolean()
  def proxy_ready?(%__MODULE__{vpn: {:up, _}, leak: %{proxy: side}}), do: passed?(side)
  def proxy_ready?(%__MODULE__{}), do: false

  @doc """
  Whether a leak check side passed. Only an explicit success counts: `:ok`,
  or the proxy side's `{:ok, :direct_unreachable}`.
  """
  @spec passed?(side()) :: boolean()
  def passed?(:ok), do: true
  def passed?({:ok, :direct_unreachable}), do: true
  def passed?(_side), do: false

  defp tunnel_reason(%__MODULE__{vpn: {:down, reason}}), do: reason
  defp tunnel_reason(%__MODULE__{vpn: :connecting}), do: :vpn_connecting
  defp tunnel_reason(%__MODULE__{}), do: nil

  defp side_reason({:error, reason}), do: reason
  defp side_reason(_ok_skipped_or_pending), do: nil

  # A side still pending on an up tunnel is being checked.
  defp side_blocking(:pending), do: :vpn_connecting
  defp side_blocking(side), do: side_reason(side)

  @spec describe(term()) :: String.t()
  def describe(reason), do: describe_known(reason) || "Built-in VPN error: #{inspect(reason)}"

  @doc """
  The copy for a VPN reason, or nil for a reason this module does not know.
  `Mydia.Downloads.BuiltIn.Status.describe/1` falls back on it, since the
  engine reports the VPN reason it was stopped for.
  """
  @spec describe_known(term()) :: String.t() | nil
  def describe_known(:missing_net_admin),
    do: "The VPN needs the NET_ADMIN capability. Add cap_add: [NET_ADMIN] to the Mydia container."

  def describe_known(:missing_tun),
    do: "The VPN needs the TUN device. Add devices: [/dev/net/tun] to the Mydia container."

  def describe_known(:missing_sys_admin),
    do:
      "The built-in VPN now needs the SYS_ADMIN capability. Add `SYS_ADMIN` under `cap_add` (next to `NET_ADMIN`), or pass `--cap-add SYS_ADMIN`, then recreate the container. Torrents that go through the VPN are stopped until then."

  def describe_known(:missing_pasta),
    do:
      "The VPN needs pasta, which this image is missing. Recreate the container from the official image."

  def describe_known(:vpn_exec_unusable),
    do:
      "The VPN helper cannot enter the VPN namespace. Remove `no-new-privileges` from the container's security options, and if you drop all capabilities and set PUID or PGID, also add `SETFCAP`. Then recreate the container. Torrents that go through the VPN are stopped until then."

  def describe_known(:mydia_is_root),
    do:
      "The built-in VPN cannot run while Mydia runs as root (PUID=0). Set PUID to a non-root user and recreate the container. Torrents that go through the VPN are stopped until then."

  def describe_known({:reserved_variable, name}),
    do: "MYDIA_VPN_#{name} is set by Mydia itself. Remove it from the container environment."

  def describe_known({:vpn_auth_failed, message}),
    do: "The VPN provider rejected the login: #{message}. Check the MYDIA_VPN_ credentials."

  def describe_known(:vpn_exec_not_found),
    do:
      "The VPN helper vpn-exec is missing from the image. Recreate the container from the official image."

  def describe_known(:vpn_down),
    do: "The VPN tunnel is down. Torrents are stopped until it returns."

  def describe_known({:vpn_down, last_log}),
    do: "The VPN tunnel is down. Torrents are stopped until it returns. Last VPN log: #{last_log}"

  def describe_known(:vpn_connecting),
    do: "The VPN tunnel is connecting. Torrents start once it is verified."

  def describe_known({:vpn_settings_write_failed, posix}),
    do:
      "Could not write the VPN settings file (#{:file.format_error(posix)}). The VPN keeps its previous settings."

  def describe_known({:vpn_settings_rejected, keys}),
    do:
      "The VPN service ignored settings Mydia wrote: #{Enum.join(keys, ", ")}. The container image and Mydia may be out of step; recreate the container."

  def describe_known(:vpn_apply_timeout),
    do:
      "The VPN service did not pick up the new settings within 30 seconds. Torrents are stopped until it does."

  def describe_known(:vpn_applying),
    do: "Applying the new VPN settings. Torrents start once the tunnel is verified."

  def describe_known({:preflight_unreadable, posix}),
    do:
      "Could not read /config/gluetun/preflight, the container's VPN capability check (#{:file.format_error(posix)}). Make it readable by the Mydia user, or recreate the container. Torrents are stopped until it can be read."

  def describe_known(:vpn_unreachable),
    do: "The VPN service is not answering. Torrents are stopped until it does."

  def describe_known(:leak_detected),
    do:
      "Torrent traffic was not going through the VPN. Torrents will not start until the VPN is fixed."

  def describe_known({:leak_check_failed, message}),
    do:
      "Could not confirm torrent traffic goes through the VPN (#{message}). Torrents are stopped."

  def describe_known({:leak_check_unreachable, message}),
    do:
      "Could not reach the relay to confirm torrent traffic goes through the VPN (#{message}). Torrents are stopped until it answers."

  def describe_known(:proxy_leak_detected),
    do: "Proxy leak check failed; requests that use the built-in VPN are refused."

  def describe_known({:proxy_leak_check_failed, message}),
    do:
      "Could not confirm requests through the built-in VPN's proxy leave through the VPN (#{message}). Requests that use the built-in VPN are refused."

  def describe_known({:proxy_leak_check_unreachable, message}),
    do:
      "Could not reach the relay through the built-in VPN's proxy (#{message}). Requests that use the built-in VPN are refused until it answers."

  def describe_known(:vpn_target_without_vpn),
    do: "Proxy target is the built-in VPN but the VPN is not configured."

  def describe_known({:port_forward_failed, message}),
    do:
      "Port forwarding failed (#{message}). Torrents keep running on the last port; seeding is limited to outgoing connections."

  def describe_known({:start_failed, reason}),
    do:
      "The built-in VPN failed to start (#{inspect(reason)}). Mydia retries automatically; saving its settings again retries at once."

  def describe_known({:moved_config_key, old, new}),
    do: "built_in_torrent.#{old} moved to vpn.#{new} in the YAML file."

  def describe_known(_other), do: nil
end
