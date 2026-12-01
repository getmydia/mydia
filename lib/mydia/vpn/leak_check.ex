defmodule Mydia.Vpn.LeakCheck do
  @moduledoc """
  Proves traffic that should use the VPN leaves through it. Each side's address
  as the relay sees it must be the VPN's public address when gluetun reports
  one (`:expected_ip`), and must differ from the address it sees from Mydia
  itself:

    * the torrent side asks from inside the VPN's network namespace
      (`vpn-exec curl`), and runs only while torrents are tunneled;
    * the proxy side asks through gluetun's loopback HTTP proxy
      (`127.0.0.1` on `vpn.proxy_port`), the target of `Mydia.Net.Proxy`'s `:vpn` routing.

  `run/1` returns `%{torrent: result, proxy: result}`; a side left out of
  `:sides` is `:skipped`. The proxy side alone passes as
  `{:ok, :direct_unreachable}` when its answer is the VPN's public address but
  Mydia's own request got no answer: it was verified against the VPN's
  address only. Each side is judged on its own, so one failing never
  marks the other failed. A request that never got an answer is
  `{:leak_check_unreachable, message}` (`{:proxy_leak_check_unreachable, _}`
  on the proxy side), kept apart from a failed verdict: an unanswered request
  says nothing about where traffic goes, and `Mydia.Vpn.Gate` tolerates a few
  of them on a reverify. Every request retries transient failures first, since
  the check runs every minute over the internet.
  """

  alias Mydia.Downloads.BuiltIn.Config
  alias Mydia.Net.Egress

  @retries 2
  @retry_delay_ms 250

  @type side :: :ok | {:ok, :direct_unreachable} | :skipped | {:error, term()}

  @doc """
  Runs the requested sides. Options: `:relay_url` (required), `:expected_ip`,
  `:sides` (`[:torrent, :proxy]` by default, `[:proxy]` while torrents are not
  tunneled), `:proxy_headers` (the `proxy-authorization` header for gluetun's
  proxy, `Mydia.Vpn.Config.proxy_auth_headers/1`; without it the proxy side
  fails) and, for tests, `:vpn_exec`, `:torrent_ip_fun`,
  `:proxy_ip_fun`, `:proxy_req_options`, `:mydia_ip_fun` and
  `:mydia_req_options`.

  Fails closed: a value that is not a parseable IP address on any side is a
  failed check, never a pass.
  """
  @spec run(keyword()) :: %{torrent: side(), proxy: side()}
  def run(opts) do
    url = String.trim_trailing(Keyword.fetch!(opts, :relay_url), "/") <> "/ip"
    sides = Keyword.get(opts, :sides, [:torrent, :proxy])
    expected_ip = Keyword.get(opts, :expected_ip)

    # Each side's answer is judged in full before Mydia's own request is made,
    # so a wrong or malformed address is a failed check even when Mydia's
    # request then gets no answer. Otherwise that would read as unreachable,
    # which the gate tolerates.
    judged =
      Map.new([:torrent, :proxy], fn side ->
        if side in sides,
          do: {side, judge(side_ip(side, url, opts), expected_ip)},
          else: {side, :skipped}
      end)

    mydia_ip = Keyword.get(opts, :mydia_ip_fun, &mydia_ip(&1, mydia_req_options(opts)))
    mydia = if Enum.any?(judged, &match?({_, {:addr, _}}, &1)), do: direct(mydia_ip.(url))

    Map.new(judged, fn {side, result} -> {side, verdict(side, result, mydia, expected_ip)} end)
  end

  defp side_ip(:torrent, url, opts) do
    # `:vpn_exec` lets tests stand in for the helper that enters the netns.
    vpn_exec = Keyword.get(opts, :vpn_exec, "vpn-exec")
    Keyword.get(opts, :torrent_ip_fun, &torrent_ip(&1, vpn_exec)).(url)
  end

  defp side_ip(:proxy, url, opts) do
    options = Keyword.get(opts, :proxy_req_options, [])
    headers = Keyword.get(opts, :proxy_headers, [])
    Keyword.get(opts, :proxy_ip_fun, &proxy_ip(&1, headers, options)).(url)
  end

  defp mydia_req_options(opts), do: Keyword.get(opts, :mydia_req_options, [])

  # {:addr, tuple} while the side's own answer passed; otherwise its final
  # failure, before Mydia's address is known.
  defp judge({:ok, ip}, expected_ip) do
    with {:ok, addr} <- parse_address(ip),
         :ok <- matches_vpn(addr, expected_ip) do
      {:addr, addr}
    end
  end

  defp judge(other, _expected_ip), do: other

  defp direct({:ok, ip}), do: parse_address(ip)
  defp direct(other), do: other

  defp verdict(_side, :skipped, _mydia, _expected_ip), do: :skipped

  defp verdict(side, {:addr, addr}, {:ok, mydia_addr}, _expected_ip),
    do: differs(side, addr, mydia_addr)

  # The proxied answer already equals gluetun's public address, so a direct
  # request that got no answer (an ISP blocking the relay, the very users who
  # route requests through the VPN) does not lock the proxy out. Without a VPN
  # address to compare with, nothing was verified.
  defp verdict(:proxy, {:addr, _addr}, {:unreachable, _message}, expected_ip)
       when is_binary(expected_ip),
       do: {:ok, :direct_unreachable}

  defp verdict(side, {:addr, _addr}, failure, _expected_ip), do: failure(side, failure)
  defp verdict(side, failure, _mydia, _expected_ip), do: failure(side, failure)

  defp failure(:torrent, :off_vpn),
    do: {:error, {:leak_check_failed, "torrent traffic is not using the VPN address"}}

  defp failure(:proxy, :off_vpn),
    do: {:error, {:proxy_leak_check_failed, "proxy traffic is not using the VPN address"}}

  defp failure(:torrent, {:unreachable, message}),
    do: {:error, {:leak_check_unreachable, message}}

  defp failure(:proxy, {:unreachable, message}),
    do: {:error, {:proxy_leak_check_unreachable, message}}

  defp failure(:torrent, {:error, message}), do: {:error, {:leak_check_failed, message}}
  defp failure(:proxy, {:error, message}), do: {:error, {:proxy_leak_check_failed, message}}

  defp differs(:torrent, same, same), do: {:error, :leak_detected}
  defp differs(:proxy, same, same), do: {:error, :proxy_leak_detected}
  defp differs(_side, _vpn, _mydia), do: :ok

  defp matches_vpn(_addr, nil), do: :ok

  defp matches_vpn(addr, expected_ip) do
    case parse_address(expected_ip) do
      {:ok, ^addr} -> :ok
      _ -> :off_vpn
    end
  end

  # Compares parsed tuples, so equal addresses written differently (for example
  # IPv6 with and without zero compression) still count as a leak.
  defp parse_address(ip) when is_binary(ip) do
    case :inet.parse_address(:binary.bin_to_list(ip)) do
      {:ok, addr} -> {:ok, addr}
      {:error, _} -> {:error, "invalid address from relay"}
    end
  end

  defp parse_address(_ip), do: {:error, "invalid address from relay"}

  # curl must not inherit the VPN credentials or Mydia's secrets.
  # `-4` keeps both sides on IPv4: Mydia's own request (Req/Mint) never uses
  # IPv6 by default, and inside the netns IPv6 is dropped by the kill switch
  # unless the tunnel carries it, so the two addresses could come from
  # different families and never match.
  #
  # The body goes to a file, not stdout. BoundedCommand merges stderr into
  # stdout, so a run that succeeded on a retry would carry the failed attempts'
  # diagnostics, and curl cannot take back a partial body it already wrote to a
  # pipe. Before retrying into a file, curl truncates it back to where the
  # attempt started, so the file holds only the successful attempt's body,
  # while stdout keeps the diagnostics for a run that failed.
  defp torrent_ip(url, vpn_exec) do
    env = Config.child_env_unset(System.get_env())

    body_path =
      Path.join(System.tmp_dir!(), "mydia-leak-check-#{System.unique_integer([:positive])}")

    # Bounds the whole curl run: three attempts of at most 10s each, plus the
    # retry delays, plus slack for process start-up.
    try do
      args = ["curl" | torrent_curl_args(url, body_path)]

      case Mydia.BoundedCommand.run(vpn_exec, args, 35_000, env: env) do
        {:ok, _diagnostics} -> read_body(body_path)
        {:error, reason} -> {:unreachable, inspect(reason)}
      end
    after
      File.rm(body_path)
    end
  end

  defp read_body(path) do
    case File.read(path) do
      {:ok, body} -> decode(body)
      {:error, posix} -> {:unreachable, "curl wrote no body (#{posix})"}
    end
  end

  # Connects through the tunnel occasionally stall while lost SYNs are
  # retransmitted, so each attempt gets a short connect timeout and curl
  # retries any failure. `--retry-max-time` stops it starting a new attempt
  # after 20s.
  defp torrent_curl_args(url, body_path) do
    ["-4", "-fsS", "--connect-timeout", "5", "--max-time", "10"] ++
      ["--retry", "#{@retries}", "--retry-delay", "1", "--retry-max-time", "20"] ++
      ["--retry-all-errors", "-o", body_path, url]
  end

  # A pooled keep-alive connection can be closed by the relay's CDN just as it
  # is reused, which surfaces as a `socket closed` transport error. The request
  # is an idempotent GET, so any transport error or 5xx is retried.
  defp mydia_ip(url, req_options) do
    :direct
    |> Egress.new(Keyword.merge(relay_options(), req_options))
    |> relay_ip(url)
  end

  # Through gluetun's proxy, with the same retries as Mydia's own request. It
  # names its proxy and is tagged :direct, so `Mydia.Net.ProxyAdapter` sends it
  # exactly as built: never through `Mydia.Net.Proxy`'s routing, whose `:vpn`
  # target waits for this very check.
  # The proxy takes only the root loop's generated credentials, so without
  # them there is nothing to check: a failed side, never an unanswered one.
  defp proxy_ip(_url, [], _req_options), do: {:error, "no credentials for the VPN's proxy"}

  defp proxy_ip(url, headers, req_options) do
    headers
    |> proxy_request()
    |> Req.merge(req_options)
    |> relay_ip(url)
  end

  @doc false
  # The proxy side's request, sending `headers` (the proxy-authorization
  # header) to gluetun's proxy. Public for tests.
  @spec proxy_request([{String.t(), String.t()}]) :: Req.Request.t()
  def proxy_request(headers) do
    options =
      Keyword.update!(relay_options(), :connect_options, fn connect ->
        connect |> Keyword.put(:proxy, proxy_tuple()) |> Keyword.put(:proxy_headers, headers)
      end)

    Egress.new(:direct, options)
  end

  defp proxy_tuple do
    case Mydia.Vpn.config() do
      %Mydia.Vpn.Config{} = config -> Mydia.Vpn.Config.proxy_tuple(config)
      nil -> Mydia.Vpn.Config.proxy_tuple(%Mydia.Vpn.Config{})
    end
  end

  defp relay_options do
    [
      retry: &retry_relay_request?/2,
      retry_delay: fn _attempt -> @retry_delay_ms end,
      max_retries: @retries,
      receive_timeout: 5_000,
      connect_options: [timeout: 5_000]
    ]
  end

  defp relay_ip(request, url) do
    case Req.get(request, url: url) do
      {:ok, %Req.Response{status: 200, body: %{"ip" => ip}}} -> {:ok, ip}
      {:ok, %Req.Response{status: 200}} -> {:error, "unexpected relay response"}
      {:ok, %Req.Response{status: status}} -> {:unreachable, "relay answered #{status}"}
      {:error, %Req.TransportError{} = e} -> {:unreachable, Exception.message(e)}
      {:error, %Req.HTTPError{} = e} -> {:unreachable, Exception.message(e)}
      # The relay answered but the body did not decode (a 200 that is not JSON).
      {:error, exception} -> {:error, Exception.message(exception)}
    end
  end

  defp retry_relay_request?(_request, %Req.TransportError{}), do: true
  defp retry_relay_request?(_request, %Req.Response{status: status}) when status >= 500, do: true
  defp retry_relay_request?(_request, _response_or_exception), do: false

  defp decode(body) do
    case Jason.decode(body) do
      {:ok, %{"ip" => ip}} -> {:ok, ip}
      _ -> {:error, "unexpected relay response"}
    end
  end
end
