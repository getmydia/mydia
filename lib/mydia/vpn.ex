defmodule Mydia.Vpn do
  @moduledoc """
  The built-in VPN: gluetun, started by the container entrypoint as root and
  observed from here. It runs whether or not the built-in torrent client does,
  since Mydia's own requests can use its loopback HTTP proxy
  (`Mydia.Net.Proxy`, `target: :vpn`).

  `Mydia.Vpn.Manager` builds `Mydia.Vpn.Config` from the runtime config, writes
  the settings file for the root-side loop and runs one `Mydia.Vpn.Supervisor`
  tree (`Mydia.Vpn.Status` and `Mydia.Vpn.Gate`) while the VPN is enabled.
  """

  alias Mydia.Vpn.{Config, Manager, Status}

  @ready_key {__MODULE__, :proxy_ready}
  @headers_key {__MODULE__, :proxy_headers}

  @doc "The config last evaluated by the manager, nil before the first one."
  @spec config() :: Config.t() | nil
  def config, do: Manager.current()

  @doc "The running VPN's status, nil when no VPN tree runs."
  @spec status() :: Status.t() | nil
  def status do
    if Process.whereis(Status), do: Status.get()
  catch
    :exit, _ -> nil
  end

  @doc """
  Whether gluetun's proxy may carry requests: true only while the tunnel is up
  and the proxy side of the leak check passed. `Mydia.Vpn.Gate` writes it on
  every change and clears it when it stops, so routing reads a
  `:persistent_term` instead of calling a process on every request. Anything
  but `true` reads as false.
  """
  @spec proxy_ready?(term()) :: boolean()
  def proxy_ready?(key \\ @ready_key), do: :persistent_term.get(key, false) == true

  @doc false
  # Written by the gate (with its own key in tests) and cleared by the manager
  # when it removes a tree.
  @spec put_proxy_ready(boolean(), term()) :: :ok
  def put_proxy_ready(ready?, key \\ @ready_key) when is_boolean(ready?) do
    # Writing the same value again would still cost a global GC scan.
    if :persistent_term.get(key, nil) != ready?, do: :persistent_term.put(key, ready?)
    :ok
  end

  @doc """
  Why gluetun's proxy may not carry requests right now, for a refusal:
  the tunnel's state or the proxy side's leak check failure from the running
  VPN's status, and `:vpn_down` when no VPN status can be read (or the status
  already reads ready while readiness is not yet written). Reads the status
  process, so routing calls it only after `proxy_ready?/0` said no.
  """
  @spec proxy_blocking_reason() :: term()
  def proxy_blocking_reason do
    case status() do
      %Status{} = status -> Status.proxy_blocking_reason(status) || :vpn_down
      nil -> :vpn_down
    end
  end

  @doc "The default readiness key, for the gate."
  def ready_key, do: @ready_key

  @doc """
  The `proxy-authorization` header for gluetun's proxy, or `[]` when the gate
  has not read the credentials (`/config/gluetun/proxyauth`) yet. The gate
  writes it before it marks the proxy ready, so a ready proxy always has it.
  """
  @spec proxy_headers(term()) :: [{String.t(), String.t()}]
  def proxy_headers(key \\ @headers_key) do
    case :persistent_term.get(key, []) do
      [{"proxy-authorization", _}] = headers -> headers
      _ -> []
    end
  end

  @doc false
  # Written by the gate on every poll, only when the value changed.
  @spec put_proxy_headers([{String.t(), String.t()}], term()) :: :ok
  def put_proxy_headers(headers, key \\ @headers_key) when is_list(headers) do
    if :persistent_term.get(key, nil) != headers, do: :persistent_term.put(key, headers)
    :ok
  end

  @doc "The default proxy-headers key, for the gate."
  def headers_key, do: @headers_key

  @doc """
  Why torrents may not run right now because of the VPN, or nil: always nil
  unless the VPN is enabled with torrents tunneled.
  """
  @spec torrent_blocking_reason() :: nil | term()
  def torrent_blocking_reason, do: torrent_blocking_reason(config(), status())

  @spec torrent_blocking_reason(Config.t() | nil, Status.t() | nil) :: nil | term()
  def torrent_blocking_reason(%Config{enabled?: true, tunnel_torrents?: true}, nil),
    do: :vpn_connecting

  def torrent_blocking_reason(%Config{enabled?: true, tunnel_torrents?: true}, %Status{} = s),
    do: Status.torrent_blocking_reason(s)

  def torrent_blocking_reason(_config, _status), do: nil
end
