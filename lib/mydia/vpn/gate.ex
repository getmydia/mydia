defmodule Mydia.Vpn.Gate do
  @moduledoc """
  Watches the built-in VPN and reports it on `Mydia.Vpn.Status`.

  Gluetun is started by the container entrypoint as root, so this process only
  observes it: the entrypoint's preflight file, the root loop's applied
  settings hash, then gluetun's control server. While gluetun reports
  `running` with readable public and tunnel addresses the tunnel is up, and the
  leak check (`Mydia.Vpn.LeakCheck`) runs for the current tunnel: the proxy
  side always, the torrent side while torrents are tunneled. Each side's
  result goes to `Status`'s `leak` part; anything short of up is
  `{:down, reason}` or `:connecting` with named reasons.

  Proxy readiness (`Mydia.Vpn.proxy_ready?/0`) follows the tunnel being up
  with the proxy side passed. It is written on every change and cleared when
  the gate stops, so it is never left true without a gate watching.

  The gate never calls the built-in engine; the engine follows `Status`.
  `Status` is only written when a value changes, so a steady tunnel does not
  re-broadcast on every poll.
  """

  use GenServer
  require Logger

  alias Mydia.Vpn.{GluetunClient, LeakCheck, Preflight, Status}

  # A gluetun restart between two polls can come back on the same public and
  # tunnel addresses, so a passed leak check also expires with time. This
  # bounds how long such a restart goes unverified, at a few relay requests
  # per check.
  @reverify_ms 60_000

  # A reverify that cannot reach the relay proves nothing either way, so a
  # side that passed keeps passing until this many in a row fail to reach it
  # (about 30s at the 10s poll). See `unreachable/5`.
  @unreachable_limit 3

  # How long a fresh gate waits for the root loop to apply the settings file
  # before reporting `:vpn_apply_timeout`. It keeps polling afterwards.
  @apply_timeout_ms 30_000

  @unreachable_tags [:leak_check_unreachable, :proxy_leak_check_unreachable]

  # The symlink the root loop points at the VPN namespace (the path compiled
  # into vpn-exec). Its target's device and inode identify the namespace.
  @netns_link "/run/mydia-netns/vpn"

  # A tunneled rqbit runs capless in a namespace with the kernel's
  # unprivileged port floor, so it cannot listen on a forwarded port below it.
  @first_unprivileged_port 1024

  def start_link(opts),
    do: GenServer.start_link(__MODULE__, opts, name: Keyword.get(opts, :name, __MODULE__))

  def child_spec(opts),
    do: %{id: Keyword.get(opts, :name, __MODULE__), start: {__MODULE__, :start_link, [opts]}}

  @impl true
  def init(opts) do
    # terminate/2 clears proxy readiness when the tree is stopped.
    Process.flag(:trap_exit, true)
    config = Keyword.fetch!(opts, :config)
    headers_key = Keyword.get(opts, :headers_key, Mydia.Vpn.headers_key())
    vpn_exec = Keyword.get(opts, :vpn_exec, "vpn-exec")

    state = %{
      config: config,
      status: Keyword.get(opts, :status, Status),
      ready_key: Keyword.get(opts, :ready_key, Mydia.Vpn.ready_key()),
      headers_key: headers_key,
      base_url: Keyword.get(opts, :base_url, Mydia.Vpn.Config.control_url(config)),
      interval_ms: Keyword.get(opts, :interval_ms, 10_000),
      verdict_fun: Keyword.get(opts, :verdict_fun, fn _verdict -> :ok end),
      # The poll writes the proxy credentials before running the check.
      leak_check:
        Keyword.get(opts, :leak_check, fn public_ip ->
          LeakCheck.run(
            relay_url: Mydia.Metadata.metadata_relay_url(),
            expected_ip: public_ip,
            proxy_headers: Mydia.Vpn.proxy_headers(headers_key),
            sides: if(config.tunnel_torrents?, do: [:torrent, :proxy], else: [:proxy])
          )
        end),
      tunnel_ip_fun:
        Keyword.get(opts, :tunnel_ip_fun, fn interface -> read_tunnel_ip(interface, vpn_exec) end),
      netns_fun: Keyword.get(opts, :netns_fun, fn -> read_netns(@netns_link) end),
      netns: nil,
      reverify_ms: Keyword.get(opts, :reverify_ms, @reverify_ms),
      expected_hash: Keyword.get(opts, :expected_hash),
      apply_timeout_ms: Keyword.get(opts, :apply_timeout_ms, @apply_timeout_ms),
      started_at: System.monotonic_time(:millisecond),
      loop_status_fun:
        Keyword.get_lazy(opts, :loop_status_fun, fn ->
          dir = config.gluetun_dir
          fn -> read_loop_status(dir) end
        end),
      verified: nil,
      unreachable: 0,
      last_vpn: :connecting,
      last_leak: Status.pending_leak(),
      last_port: nil
    }

    Mydia.Vpn.put_proxy_ready(false, state.ready_key)
    Status.merge(state.status, %{vpn: :connecting, leak: state.last_leak})
    {:ok, state, {:continue, :start}}
  end

  @impl true
  def handle_continue(:start, state) do
    verdict(state, {:blocked, :vpn_connecting})
    send(self(), :poll)
    {:noreply, state}
  end

  @impl true
  def handle_info(:poll, state) do
    state = safe_poll(state)
    Process.send_after(self(), :poll, state.interval_ms)
    {:noreply, state}
  end

  def handle_info(_message, state), do: {:noreply, state}

  @impl true
  def terminate(_reason, state) do
    Mydia.Vpn.put_proxy_ready(false, state.ready_key)
  end

  # Any failure while observing the tunnel fails closed instead of crashing.
  defp safe_poll(state) do
    poll(state)
  rescue
    e ->
      Logger.error("VPN gate poll raised: #{Exception.format(:error, e, __STACKTRACE__)}")
      down(state, {:leak_check_failed, Exception.message(e)})
  catch
    kind, reason ->
      Logger.error("VPN gate poll failed: #{inspect({kind, reason})}")
      down(state, {:leak_check_failed, inspect(reason)})
  end

  defp poll(state) do
    with :ok <- preflight(state.config.gluetun_dir),
         :ok <- loop_status(state),
         {:ok, req} <- client(state),
         :ok <- proxy_auth(state),
         {:ok, "running"} <- status(req, state) do
      up(req, state)
    else
      :applying -> connecting(state)
      {:down, reason} -> down(state, reason)
    end
  end

  # Gluetun keeps running across a settings change, so its status says nothing
  # about the new settings. The root loop reports the hash of the settings file
  # it last applied; until that equals the one Mydia wrote, the tunnel counts
  # as connecting. No expected hash means no gate. A missing or unreadable file is a
  # mismatch, so this fails closed.
  defp loop_status(%{expected_hash: nil}), do: :ok

  defp loop_status(state) do
    case state.loop_status_fun.() do
      {:ok, %{hash: hash} = applied} when hash == state.expected_hash ->
        rejected(applied)

      _ ->
        if System.monotonic_time(:millisecond) - state.started_at >= state.apply_timeout_ms,
          do: {:down, :vpn_apply_timeout},
          else: :applying
    end
  end

  defp rejected(%{dropped: dropped} = applied) do
    keys = dropped ++ invalid_entry(Map.get(applied, :invalid, 0))
    if keys == [], do: :ok, else: {:down, {:vpn_settings_rejected, keys}}
  end

  defp invalid_entry(n) when is_integer(n) and n > 0, do: ["#{n} invalid lines"]
  defp invalid_entry(_), do: []

  @doc false
  # Parses `<gluetun_dir>/loop-status`; unknown lines are ignored.
  def read_loop_status(dir) do
    case File.read(Path.join(dir, "loop-status")) do
      {:ok, body} -> {:ok, parse_loop_status(body)}
      {:error, _} -> :error
    end
  end

  @doc false
  def parse_loop_status(body) do
    body
    |> String.split("\n", trim: true)
    |> Enum.reduce(%{hash: nil, dropped: [], invalid: 0}, fn line, acc ->
      case String.split(String.trim(line), "=", parts: 2) do
        ["hash", v] -> %{acc | hash: String.trim(v)}
        ["dropped", v] -> %{acc | dropped: split_keys(v)}
        ["invalid", v] -> %{acc | invalid: parse_count(v)}
        _ -> acc
      end
    end)
  end

  defp split_keys(v),
    do: v |> String.split(",", trim: true) |> Enum.map(&String.trim/1) |> Enum.reject(&(&1 == ""))

  defp parse_count(v) do
    case Integer.parse(String.trim(v)) do
      {n, ""} when n > 0 -> n
      _ -> 0
    end
  end

  # Torrents listen on the tunnel address, so an unreadable one gets the same
  # treatment as an unreadable public address. Both are read every poll, so a
  # changed address shows on the status and re-runs the leak check.
  #
  # The namespace is read too. The root loop rebuilds it when one of its
  # holders dies, and gluetun can be back before the next poll on the same
  # addresses and port, while rqbit still runs in the old namespace with no
  # tunnel. A new namespace therefore counts as a reconnect: one poll
  # connecting (torrents stopped, proxy unready), then a fresh leak check, and
  # the identity reaches the engine, which restarts rqbit on a new one. It is
  # read again after the addresses: a rebuild between the two reads would
  # pair the old identity with addresses from the new namespace, so a
  # mismatch counts as connecting and nothing is published. The leak-check
  # cache is keyed on the identity too.
  defp up(req, state) do
    with {:ok, netns} <- state.netns_fun.(),
         :ok <- same_netns(state, netns),
         {:ok, ip} when is_binary(ip) and ip != "" <- GluetunClient.public_ip(req),
         {:ok, tunnel_ip} <- state.tunnel_ip_fun.(state.config.interface),
         {:ok, ^netns} <- state.netns_fun.() do
      verify(req, ip, tunnel_ip, %{state | netns: netns})
    else
      {:moved, netns} ->
        Logger.warning("The VPN's network namespace was rebuilt; reconnecting torrents")
        %{connecting(state) | netns: netns}

      _ ->
        connecting(state)
    end
  end

  defp same_netns(%{netns: nil}, _netns), do: :ok
  defp same_netns(%{netns: netns}, netns), do: :ok
  defp same_netns(_state, netns), do: {:moved, netns}

  @doc false
  # The VPN namespace's identity, `{major, minor, inode}` of what `link`
  # points at (`/proc/<mydia holder>/ns/net`, which Mydia may stat: the holder
  # is its own process). Missing or unreadable is `:error`, and the tunnel
  # then counts as connecting, as vpn-exec would fail the same way.
  def read_netns(link) do
    case File.stat(link) do
      {:ok, %File.Stat{major_device: major, minor_device: minor, inode: inode}} ->
        {:ok, {major, minor, inode}}

      {:error, _} ->
        :error
    end
  end

  # The tunnel is up but an address is unreadable, so it cannot be verified.
  defp connecting(state) do
    state = put_tunnel(state, :connecting, Status.pending_leak())
    verdict(state, {:blocked, :vpn_connecting})
    %{state | verified: nil}
  end

  # A new public or tunnel address, or a new namespace, means the tunnel
  # restarted since the last leak check; so may an old check, see
  # @reverify_ms.
  defp verify(req, ip, tunnel_ip, state) do
    now = System.monotonic_time(:millisecond)
    netns = state.netns

    case state.verified do
      {^ip, ^tunnel_ip, ^netns, at} when now - at < state.reverify_ms ->
        tunnel_up(req, ip, tunnel_ip, state.last_leak, state)

      _ ->
        judge(req, ip, tunnel_ip, state.leak_check.(ip), now, state)
    end
  end

  defp judge(req, ip, tunnel_ip, leak, now, state) do
    leak = Map.merge(Status.pending_leak(), leak)

    cond do
      tolerated?(ip, tunnel_ip, leak, state) ->
        unreachable(req, ip, tunnel_ip, leak, state)

      Enum.all?(Map.values(leak), &passed_or_skipped?/1) ->
        state = %{state | verified: {ip, tunnel_ip, state.netns, now}, unreachable: 0}
        tunnel_up(req, ip, tunnel_ip, leak, state)

      # A failed side is checked again on the next poll.
      true ->
        tunnel_up(req, ip, tunnel_ip, leak, %{state | verified: nil, unreachable: 0})
    end
  end

  # Only a reverify is tolerated: gluetun reports running, the public and
  # tunnel addresses are the ones the last passed check saw, and every side
  # that went unanswered had passed. Torrents are bound to the tunnel and the
  # proxy runs inside it, so gluetun's firewall drops their traffic if the
  # tunnel goes; a relay that does not answer is not evidence of a leak. A
  # first check, a changed address, a side that answered wrong, or the limit
  # reached fails closed.
  defp tolerated?(
         ip,
         tunnel_ip,
         leak,
         %{verified: {ip, tunnel_ip, netns, _}, netns: netns} = state
       ) do
    unanswered = for {side, {:error, {tag, _}}} <- leak, tag in @unreachable_tags, do: side

    unanswered != [] and state.unreachable + 1 < @unreachable_limit and
      Enum.all?(leak, fn {side, result} ->
        if side in unanswered,
          do: Status.passed?(Map.fetch!(state.last_leak, side)),
          else: passed_or_skipped?(result)
      end)
  end

  defp tolerated?(_ip, _tunnel_ip, _leak, _state), do: false

  defp passed_or_skipped?(side), do: side == :skipped or Status.passed?(side)

  # `verified` keeps its old timestamp, so the next poll checks again.
  defp unreachable(req, ip, tunnel_ip, leak, state) do
    count = state.unreachable + 1

    messages =
      for {_side, {:error, {tag, message}}} <- leak, tag in @unreachable_tags, do: message

    Logger.warning(
      "VPN leak check could not reach the relay (#{count} of #{@unreachable_limit}), " <>
        "the VPN stays in use: #{Enum.join(messages, "; ")}"
    )

    tunnel_up(req, ip, tunnel_ip, state.last_leak, %{state | unreachable: count})
  end

  defp tunnel_up(req, ip, tunnel_ip, leak, state) do
    vpn =
      {:up,
       %{provider: state.config.provider, public_ip: ip, tunnel_ip: tunnel_ip, netns: state.netns}}

    state = put_tunnel(state, vpn, leak)

    case leak.torrent do
      :ok ->
        {state, port} = listen_port(GluetunClient.forwarded_port(req), state)
        verdict(state, {:ready, port, tunnel_ip})
        state

      :skipped ->
        verdict(state, {:ready, nil, tunnel_ip})
        state

      {:error, reason} ->
        verdict(state, {:blocked, reason})
        %{state | last_port: nil}

      :pending ->
        verdict(state, {:blocked, :vpn_connecting})
        state
    end
  end

  # Once a port was forwarded on this tunnel, a failed or empty read keeps the
  # torrents on that port and reports the failure, instead of restarting rqbit
  # on the static port and back. The static port is only for a tunnel that
  # never had one forwarded.
  defp listen_port({:ok, n}, state) when is_integer(n) and n >= @first_unprivileged_port,
    do: {put_port(state, {:forwarded, n}), n}

  # A forwarded port below 1024 is unusable for a tunneled rqbit: it fails
  # like an unreadable forward, keeping the last forwarded port or falling
  # back to the static one, and the reason names the port.
  defp listen_port({:ok, n} = result, state) when is_integer(n) and n > 0,
    do: forward_failed(result, last_forwarded(state) || state.config.port, state)

  defp listen_port(result, %{last_port: {:forwarded, last, _since}} = state),
    do: forward_failed(result, last, state)

  defp listen_port(result, %{last_port: {:failed, _reason, last}} = state),
    do: forward_failed(result, last, state)

  defp listen_port(_result, state),
    do: {put_port(state, {:static, state.config.port}), state.config.port}

  defp last_forwarded(%{last_port: {:forwarded, last, _since}}), do: last
  defp last_forwarded(%{last_port: {:failed, _reason, last}}), do: last
  defp last_forwarded(_state), do: nil

  defp forward_failed(result, last, state),
    do: {put_port(state, {:failed, {:port_forward_failed, forward_error(result)}, last}), last}

  defp forward_error({:ok, n}) when is_integer(n) and n > 0,
    do:
      "the provider forwarded port #{n}, below 1024, which the built-in client cannot listen on inside the VPN"

  defp forward_error({:ok, _none}), do: "gluetun reports no forwarded port"
  defp forward_error({:error, {:http_status, status}}), do: "gluetun answered #{status}"
  defp forward_error({:error, reason}) when is_binary(reason), do: reason
  defp forward_error(other), do: inspect(other)

  @doc false
  # The first IPv4 address of the tunnel interface, from
  # `vpn-exec ip -4 -o addr show dev <interface>`: the tunnel exists only in
  # the VPN's network namespace, which vpn-exec enters.
  def read_tunnel_ip(interface, vpn_exec \\ "vpn-exec") do
    {command, args} = tunnel_ip_command(interface, vpn_exec)

    case Mydia.BoundedCommand.run(command, args, 5_000) do
      {:ok, output} -> parse_tunnel_ip(output)
      {:error, reason} -> {:error, reason}
    end
  end

  @doc false
  def tunnel_ip_command(interface, vpn_exec),
    do: {vpn_exec, ["ip", "-4", "-o", "addr", "show", "dev", interface]}

  @doc false
  def parse_tunnel_ip(output) do
    with [_, addr] <- Regex.run(~r/\binet (\d+\.\d+\.\d+\.\d+)\//, output),
         {:ok, _} <- :inet.parse_address(String.to_charlist(addr)) do
      {:ok, addr}
    else
      _ -> {:error, :no_tunnel_address}
    end
  end

  defp down(state, reason) do
    state = put_tunnel(state, {:down, reason}, Status.pending_leak())
    verdict(state, {:blocked, reason})
    %{state | verified: nil, unreachable: 0, last_port: nil}
  end

  # A test seam: what torrents may do after this poll.
  defp verdict(state, verdict), do: state.verdict_fun.(verdict)

  defp put_tunnel(%{last_vpn: vpn, last_leak: leak} = state, vpn, leak), do: state

  defp put_tunnel(state, vpn, leak) do
    log_transition(state.last_vpn, vpn, state.last_leak, leak)
    # Readiness first: routing reads it, and it must already be false by the
    # time anyone hears the tunnel went down.
    ready? = Status.proxy_ready?(%Status{vpn: vpn, leak: leak})
    Mydia.Vpn.put_proxy_ready(ready?, state.ready_key)
    Status.merge(state.status, %{vpn: vpn, leak: leak})
    %{state | last_vpn: vpn, last_leak: leak}
  end

  defp log_transition(old_vpn, vpn, old_leak, leak) do
    with {:down, reason} <- vpn, false <- old_vpn == vpn do
      Logger.error("VPN down: #{Status.describe(reason)}")
    end

    for {side, {:error, reason} = result} <- leak, Map.fetch!(old_leak, side) != result do
      Logger.error("VPN leak check failed: #{Status.describe(reason)}")
    end

    if leak.proxy == {:ok, :direct_unreachable} and old_leak.proxy != leak.proxy do
      Logger.warning(
        "VPN leak check: direct request to the relay failed; " <>
          "proxy verified against the VPN's public address only"
      )
    end

    :ok
  end

  # A forwarded port is identified by its number alone; `since` records when
  # that number was first seen and survives repeated polls.
  defp put_port(%{last_port: {:forwarded, n, _}} = state, {:forwarded, n}), do: state
  defp put_port(%{last_port: {:static, n}} = state, {:static, n}), do: state
  defp put_port(%{last_port: {:failed, r, n}} = state, {:failed, r, n}), do: state

  defp put_port(state, {:forwarded, n}) do
    value = {:forwarded, n, DateTime.utc_now()}
    Status.put(state.status, :port, value)
    %{state | last_port: value}
  end

  defp put_port(state, value) do
    with {:failed, reason, last} <- value do
      Logger.warning("VPN port forwarding: #{Status.describe(reason)}; listening on #{last}")
    end

    Status.put(state.status, :port, value)
    %{state | last_port: value}
  end

  defp preflight(dir) do
    with {:ok, map} <- Preflight.read(dir),
         nil <- Preflight.blocking_reason(map) do
      :ok
    else
      :absent -> {:down, :vpn_unreachable}
      {:error, posix} -> {:down, {:preflight_unreadable, posix}}
      reason when is_atom(reason) -> {:down, reason}
    end
  end

  defp client(state) do
    case File.read(Path.join(state.config.gluetun_dir, "apikey")) do
      {:ok, key} -> {:ok, GluetunClient.new(state.base_url, String.trim(key))}
      {:error, _} -> {:down, unreachable_reason(state.config.gluetun_dir)}
    end
  end

  # The root loop writes gluetun's proxy credentials next to the API key at
  # each boot. Routing and the leak check send them; without them the proxy
  # refuses every request, so the VPN counts as unreachable.
  defp proxy_auth(state) do
    case Mydia.Vpn.Config.proxy_auth_headers(state.config.gluetun_dir) do
      {:ok, headers} ->
        Mydia.Vpn.put_proxy_headers(headers, state.headers_key)

      :error ->
        Mydia.Vpn.put_proxy_headers([], state.headers_key)
        {:down, unreachable_reason(state.config.gluetun_dir)}
    end
  end

  defp status(req, state) do
    case GluetunClient.vpn_status(req) do
      {:ok, "running"} = ok -> ok
      {:ok, _other} -> {:down, last_error(state.config.gluetun_dir, :vpn_down)}
      {:error, _} -> {:down, unreachable_reason(state.config.gluetun_dir)}
    end
  end

  # Bad gluetun settings make it exit before its control server listens, so
  # an unreachable gluetun usually has the explanation at the end of its log.
  defp unreachable_reason(dir), do: last_error(dir, :vpn_unreachable)

  @log_tail_bytes 65_536

  # The last failure line in the tail of gluetun.log, which the entrypoint
  # rotates only between gluetun restarts, so it can still be large.
  defp last_error(dir, fallback) do
    with {:ok, tail} <- read_tail(Path.join(dir, "gluetun.log"), @log_tail_bytes),
         line when is_binary(line) <-
           tail |> String.split("\n", trim: true) |> Enum.reverse() |> Enum.find(&failure_line?/1) do
      {:vpn_down, strip_timestamp(line)}
    else
      _ -> fallback
    end
  end

  # gluetun stamps every line (`2026-11-04T19:52:12Z ERROR ...`). Left in the
  # reason, a restart loop repeating one error would look like a new
  # transition on every poll.
  # Gluetun logs an OpenVPN handshake that never completes (a retired server,
  # blocked UDP) as a WARN, not an ERROR, and retries forever. Without it the
  # status only ever said the tunnel was down or connecting.
  defp failure_line?(line), do: line =~ "ERROR" or line =~ "WARN [openvpn] TLS Error"

  defp strip_timestamp(line) do
    line
    |> String.trim()
    |> String.replace(
      ~r/^\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:?\d{2})?\s*/,
      ""
    )
  end

  defp read_tail(path, bytes) do
    with {:ok, %File.Stat{size: size}} <- File.stat(path),
         {:ok, {:ok, data}} <-
           File.open(path, [:read, :binary], &:file.pread(&1, max(size - bytes, 0), bytes)) do
      {:ok, data}
    else
      _ -> :error
    end
  end
end
