defmodule Mydia.Plugins.Net.Gate do
  @moduledoc """
  SSRF-resistant outbound HTTP gate — the plugin platform's security boundary
  (KTD5, R6).

  A WASM guest has no ambient sockets (WASM core + WASI Preview 1 expose no
  socket-creation API), so this gate is a plugin's *only* network egress, reached
  through the `http_request` host function (`Mydia.Plugins.HostFunctions`). Every
  call passes the full validation chain before any connection is made:

    1. **Parse & normalize.** Only `http`/`https`; URLs with embedded userinfo
       (`user:pass@host`) or ambiguous numeric hosts (decimal/octal/hex integer
       literals) are rejected outright.
    2. **Exact-hostname allowlist.** The host must match one of the plugin's
       granted `net:http` hostnames exactly (case-insensitive). No wildcards —
       a wildcard is a DNS-subdomain exfiltration channel.
    3. **Resolve & validate every IP.** The gate resolves A + AAAA itself and
       rejects the call if *any* resolved address is loopback / RFC1918 /
       link-local (incl. `169.254.169.254`) / CGNAT / ULA / multicast / reserved.
       IPv4-mapped and NAT64 IPv6 addresses are unwrapped and the embedded IPv4
       is validated, so `::ffff:169.254.169.254` cannot slip through.
    4. **Pin the connection to the validated IP.** The request connects to the
       validated IP literal; the original hostname is passed only via
       `connect_options: [hostname: host]` for TLS SNI / certificate
       verification. The adapter never re-resolves, so the validate→connect
       DNS-rebinding (TOCTOU) window is closed.
    5. **No redirect following, capped response, aggressive timeouts.** A 3xx is
       returned verbatim (never followed), so a `Location` pointing at a private
       IP cannot escape the gate. Responses past `max_bytes` are rejected.

  **Approved endpoints** are the one production exception: a request whose
  scheme, host and port exactly match an entry in `:approved_endpoints` (the
  plugin instance's operator-confirmed endpoints) skips the allowlist and may
  resolve to a private address (RFC1918, CGNAT, ULA, loopback). Link-local
  addresses, including the `169.254.169.254` metadata address, stay refused even
  for an approved endpoint, as do `0.0.0.0/8`, `::`, multicast and reserved
  (>= 240.0.0.0) addresses. Nothing a guest sends can add one.

  **Under an outbound proxy** nothing above changes. `Mydia.Net.ProxyAdapter`
  routes on `connect_options[:hostname]`, so a proxied gate request becomes
  `CONNECT <validated-ip>:<port>` to the proxy, and Mint's tunnel still uses
  `:hostname` for SNI and certificate verification. A plain-http request becomes
  `GET http://<validated-ip>:<port>/...` (the adapter drops `:hostname` for that
  hop, so Mint does not write the name into the request line), with the gate's
  `host` header still naming the site. The proxy never resolves the
  name, so the validate-then-connect rebinding window stays closed. An approved
  endpoint pinned to a private or loopback address goes direct instead, since
  the proxy cannot reach the operator's LAN (or treats loopback as its own).
  The cost is
  that the gate still resolves DNS itself: plugins need working DNS inside the
  container even when every connection goes through a proxy.

  Which resolver answers depends on the route `Mydia.Net.Proxy.route/3` gives
  the request's `:egress` category. With the built-in VPN as the proxy target the
  name is resolved against gluetun's DNS (`127.0.0.1:53`), never the system
  resolver, so the hostname does not leak to untunneled DNS; when the VPN is not
  ready the call fails with the VPN's message before any lookup or connection.
  A direct route or an external proxy URL keeps the system resolver. The
  address checks and pinning apply to either answer. Tests inject the tunneled
  resolver with `:tunneled_resolver`.

  Every call emits a `plugin` audit event (slug, URL, status, byte size) so
  egress is queryable and surfaceable in the admin UI (U9).

  ## Test seam

  `:allow_private` (default `false`) skips the private-range check. It is set
  **only** by tests so a happy-path round trip can run against a loopback Bypass
  server; production wiring never sets it, and a guest can never reach it (it is
  a host-side Elixir option, not part of the guest request).
  """

  import Bitwise

  require Logger

  alias Mydia.Events
  alias Mydia.Net.Egress
  alias Mydia.Plugins.Error

  @default_timeout_ms 5_000
  @default_max_bytes 1_048_576

  @type result :: %{status: non_neg_integer(), headers: map(), body: binary()}

  @doc """
  Performs a gated request to `url`.

  Required option:

    * `:allowed_hosts` — the plugin's granted exact `net:http` hostnames.

  Optional:

    * `:slug` — plugin slug, for the audit event
    * `:method` — `"GET"` (default), `"POST"`, …
    * `:headers` — request headers as a map
    * `:body` — request body (binary)
    * `:max_bytes` — response cap (default 1 MiB)
    * `:timeout` — connect/receive timeout in ms (default 5000)
    * `:resolver` — `(host -> {:ok, [ip_tuple]} | {:error, term})`, injected in tests
    * `:allow_private` — test seam (see moduledoc)
    * `:approved_endpoints` - exact `%{"scheme", "host", "port"}` entries the operator approved
    * `:egress` - the `Mydia.Net.Egress` category the request is tagged with
      (default `:other`), which decides whether the configured proxy applies
    * `:audit` - `:full` (default, the whole URL), `:redacted` (URL without query
      string, fragment or userinfo; the path is kept, so secrets in path segments
      are NOT stripped) or `false` (no event). For high-volume callers whose URLs
      carry credentials in the query string. Any other value raises `ArgumentError`
      before the request is made.
  """
  @spec request(String.t(), keyword()) :: {:ok, result()} | {:error, Error.t()}
  def request(url, opts) when is_binary(url) do
    allowed = Keyword.get(opts, :allowed_hosts, [])
    approved_endpoints = Keyword.get(opts, :approved_endpoints, [])
    audit_mode = fetch_audit_mode!(opts)
    started = System.monotonic_time()

    outcome =
      with {:ok, uri} <- parse_url(url),
           approved? = approved_endpoint?(uri, approved_endpoints),
           :ok <- check_allowlist(uri.host, allowed, approved?),
           {:ok, resolver} <- choose_resolver(uri.host, opts),
           resolve_opts = opts |> private_opts(approved?) |> Keyword.put(:resolver, resolver),
           {:ok, ip} <- resolve_and_validate(uri.host, resolve_opts) do
        perform(uri, ip, opts)
      end

    duration_ms =
      System.convert_time_unit(System.monotonic_time() - started, :native, :millisecond)

    audit(audit_mode, url, outcome, duration_ms, opts)
    outcome
  end

  # An approved endpoint is operator-confirmed (typed into a host-granting
  # setting or picked in a setup `choice` step), so it may resolve to a private
  # address (RFC1918, CGNAT, ULA, loopback). Link-local, which holds the cloud
  # metadata address 169.254.169.254, stays refused: setup choices are offered by
  # the plugin, so approval must never reach it. The test seam is the only other
  # way past the private-range check.
  defp private_opts(opts, true), do: Keyword.put(opts, :allow_private_except_link_local, true)
  defp private_opts(opts, false), do: opts

  # ── 1. Parse & normalize ──────────────────────────────────────────────────

  defp parse_url(url) do
    uri = URI.parse(url)

    cond do
      uri.scheme not in ["http", "https"] ->
        {:error, Error.new(:invalid_url, "scheme must be http or https")}

      is_nil(uri.host) or uri.host == "" ->
        {:error, Error.new(:invalid_url, "missing host")}

      uri.userinfo != nil ->
        {:error, Error.new(:invalid_url, "userinfo in URL is not allowed")}

      numeric_host?(uri.host) ->
        {:error, Error.new(:invalid_url, "ambiguous numeric host: #{uri.host}")}

      true ->
        {:ok, uri}
    end
  end

  # Reject integer-encoded hosts (decimal `2130706433`, hex `0x7f000001`) that
  # resolvers/curl would treat as IPs but `:inet` will not — they are a private-
  # IP smuggling vector. Genuine dotted IPv4/bracketed IPv6 literals pass.
  defp numeric_host?(host) do
    cond do
      String.starts_with?(host, "0x") or String.starts_with?(host, "0X") -> true
      Regex.match?(~r/^\d+$/, host) -> true
      true -> false
    end
  end

  # ── 2. Exact-hostname allowlist ───────────────────────────────────────────

  defp check_allowlist(_host, _allowed, true), do: :ok

  defp check_allowlist(host, allowed, false) do
    host_down = String.downcase(host)
    allowed_down = Enum.map(allowed, &String.downcase/1)

    if host_down in allowed_down do
      :ok
    else
      {:error,
       Error.new(:capability_denied, "host #{host} is not on the plugin's net:http allowlist")}
    end
  end

  # Exact scheme + host + port match against the instance's approved endpoints.
  # `URI.parse/1` already fills the scheme's default port, so an endpoint on 80
  # approves `http://host/`.
  defp approved_endpoint?(%URI{scheme: scheme, host: host, port: port}, endpoints) do
    host = String.downcase(host)

    Enum.any?(endpoints, fn ep ->
      String.downcase(to_string(ep["scheme"])) == scheme and
        String.downcase(to_string(ep["host"])) == host and
        endpoint_port(ep["port"]) == port
    end)
  end

  defp endpoint_port(port) when is_integer(port), do: port

  defp endpoint_port(port) when is_binary(port) do
    case Integer.parse(port) do
      {n, ""} -> n
      _ -> nil
    end
  end

  defp endpoint_port(_), do: nil

  # ── 3. Resolve & validate ─────────────────────────────────────────────────

  # Picks the resolver by how the request will be routed. A request the proxy
  # config would refuse (built-in VPN not ready) stops here, before any lookup.
  # Under the built-in VPN target the name is resolved through gluetun's DNS,
  # so it never reaches untunneled DNS. Everything else uses the system
  # resolver (or the injected `:resolver`). Validation and pinning are the same
  # whichever resolver answered.
  defp choose_resolver(host, opts) do
    config = Mydia.Net.Proxy.current()

    case Mydia.Net.Proxy.route(host, Keyword.get(opts, :egress, :other), config) do
      {:error, exception} ->
        {:error, Error.new(:network_error, Exception.message(exception), %{dispatched: false})}

      {:proxy, _} when config.target == :vpn ->
        {:ok, Keyword.get(opts, :tunneled_resolver, &tunneled_resolve/1)}

      _direct_or_url_proxy ->
        {:ok, Keyword.get(opts, :resolver, &default_resolve/1)}
    end
  end

  # gluetun's DNS-over-TLS forwarder, which listens on loopback inside the
  # shared network namespace.
  @tunnel_nameservers [{{127, 0, 0, 1}, 53}]

  defp tunneled_resolve(host) do
    charlist = String.to_charlist(host)

    case :inet.parse_address(charlist) do
      {:ok, ip} ->
        {:ok, [ip]}

      {:error, _} ->
        opts = [nameservers: @tunnel_nameservers]

        case :inet_res.lookup(charlist, :in, :a, opts) ++
               :inet_res.lookup(charlist, :in, :aaaa, opts) do
          [] -> {:error, :nxdomain}
          ips -> {:ok, ips}
        end
    end
  end

  defp resolve_and_validate(host, opts) do
    resolver = Keyword.get(opts, :resolver, &default_resolve/1)

    case resolver.(host) do
      {:ok, []} ->
        {:error, Error.new(:network_error, "no addresses for #{host}", %{dispatched: false})}

      {:ok, ips} ->
        validate_resolved(ips, opts)

      {:error, reason} ->
        # `dispatched: false` marks a failure before anything was sent, so a
        # caller counting requests can tell it from a later network error.
        {:error,
         Error.new(:network_error, "could not resolve #{host}: #{inspect(reason)}", %{
           dispatched: false
         })}
    end
  end

  @doc false
  # The address check on already-resolved IPs, exposed so tests can assert on it
  # without opening a connection. Options: `:allow_private` (the test seam) and
  # `:allow_private_except_link_local` (set for an approved endpoint).
  #
  # All resolved addresses must be public (deny-if-any-private) so a multi-record
  # name can't smuggle one private answer past the gate. Returns one validated IP
  # to pin the connection to.
  @spec validate_resolved([:inet.ip_address()], keyword()) ::
          {:ok, :inet.ip_address()} | {:error, Error.t()}
  def validate_resolved([_ | _] = ips, opts) do
    allow_private = Keyword.get(opts, :allow_private, false)
    approved? = Keyword.get(opts, :allow_private_except_link_local, false)

    cond do
      allow_private ->
        {:ok, hd(ips)}

      approved? ->
        case Enum.find(ips, &never_approvable?/1) do
          nil ->
            {:ok, hd(ips)}

          blocked ->
            {:error,
             Error.new(
               :blocked,
               "destination resolves to an address that cannot be approved: #{fmt_ip(blocked)}"
             )}
        end

      blocked = Enum.find(ips, &(not public_ip?(&1))) ->
        {:error,
         Error.new(:blocked, "destination resolves to a private/blocked IP: #{fmt_ip(blocked)}")}

      true ->
        {:ok, hd(ips)}
    end
  end

  defp default_resolve(host) do
    charlist = String.to_charlist(host)

    case :inet.parse_address(charlist) do
      {:ok, ip} ->
        {:ok, [ip]}

      {:error, _} ->
        v4 = getaddrs(charlist, :inet)
        v6 = getaddrs(charlist, :inet6)

        case v4 ++ v6 do
          [] -> {:error, :nxdomain}
          ips -> {:ok, ips}
        end
    end
  end

  defp getaddrs(charlist, family) do
    case :inet.getaddrs(charlist, family) do
      {:ok, ips} -> ips
      {:error, _} -> []
    end
  end

  # ── IP classification ─────────────────────────────────────────────────────

  # Addresses no operator approval can make reachable: link-local (which holds
  # the metadata address), "this network" 0.0.0.0/8 and ::, multicast
  # (224.0.0.0/4, ff00::/8) and reserved (>= 240.0.0.0). Unwraps IPv4-mapped and
  # NAT64 forms. Loopback, RFC1918, CGNAT and ULA stay approvable.
  defp never_approvable?({a, b, _, _}), do: a == 0 or a >= 224 or (a == 169 and b == 254)

  defp never_approvable?({0, 0, 0, 0, 0, 0, 0, 0}), do: true

  defp never_approvable?({0, 0, 0, 0, 0, 0xFFFF, g7, g8}),
    do: never_approvable?(embedded_v4(g7, g8))

  defp never_approvable?({0x0064, 0xFF9B, 0, 0, 0, 0, g7, g8}),
    do: never_approvable?(embedded_v4(g7, g8))

  defp never_approvable?({h1, _, _, _, _, _, _, _}),
    do: (h1 &&& 0xFFC0) == 0xFE80 or (h1 &&& 0xFF00) == 0xFF00

  @doc false
  @spec public_ip?(:inet.ip_address()) :: boolean()
  def public_ip?({a, b, _c, _d}) do
    cond do
      a == 0 -> false
      a == 10 -> false
      a == 127 -> false
      a == 169 and b == 254 -> false
      a == 172 and b in 16..31 -> false
      a == 192 and b == 168 -> false
      a == 192 and b == 0 -> false
      a == 100 and b in 64..127 -> false
      a == 198 and b in 18..19 -> false
      a >= 224 -> false
      true -> true
    end
  end

  def public_ip?({0, 0, 0, 0, 0, 0xFFFF, g7, g8}) do
    # IPv4-mapped IPv6 (::ffff:a.b.c.d) — validate the embedded IPv4.
    public_ip?(embedded_v4(g7, g8))
  end

  def public_ip?({0x0064, 0xFF9B, 0, 0, 0, 0, g7, g8}) do
    # NAT64 (64:ff9b::/96) — validate the embedded IPv4.
    public_ip?(embedded_v4(g7, g8))
  end

  def public_ip?({h1, h2, h3, h4, h5, h6, h7, h8}) do
    cond do
      {h1, h2, h3, h4, h5, h6, h7, h8} == {0, 0, 0, 0, 0, 0, 0, 0} -> false
      {h1, h2, h3, h4, h5, h6, h7, h8} == {0, 0, 0, 0, 0, 0, 0, 1} -> false
      (h1 &&& 0xFE00) == 0xFC00 -> false
      (h1 &&& 0xFFC0) == 0xFE80 -> false
      (h1 &&& 0xFF00) == 0xFF00 -> false
      h1 == 0x2001 and h2 == 0x0DB8 -> false
      true -> true
    end
  end

  defp embedded_v4(g7, g8), do: {g7 >>> 8, g7 &&& 0xFF, g8 >>> 8, g8 &&& 0xFF}

  defp fmt_ip(ip), do: ip |> :inet.ntoa() |> to_string()

  # ── 4 & 5. Pin connection, no redirects, size cap ─────────────────────────

  defp perform(uri, ip, opts) do
    timeout = Keyword.get(opts, :timeout, @default_timeout_ms)
    egress = Keyword.get(opts, :egress, :other)
    max_bytes = Keyword.get(opts, :max_bytes, @default_max_bytes)
    headers = Keyword.get(opts, :headers, %{})
    body = Keyword.get(opts, :body)

    with {:ok, method} <- normalize_method(Keyword.get(opts, :method, "GET")) do
      pinned_url = pin_url(uri, ip)

      req_opts =
        [
          method: method,
          url: pinned_url,
          headers: Map.put(headers, "host", uri.authority || uri.host),
          connect_options: [hostname: uri.host, timeout: timeout],
          # The authoritative deadline is the outer task timeout below; an
          # `:infinity` receive avoids Finch's streaming-timeout path, which exits
          # the streaming process with `:shutdown` instead of returning cleanly.
          receive_timeout: :infinity,
          redirect: false,
          retry: false,
          decode_body: false,
          into: size_capped_collector(max_bytes)
        ]
        |> maybe_put_body(body)

      # Run the request in an isolated, monitored task. In production the gate is
      # called from the Wasmex instance process running the guest's host-function
      # callback; Finch's streaming links a worker to the caller, so a transport
      # abort would otherwise propagate `:shutdown` and kill the guest. async_nolink
      # turns that into a deliverable message, and the outer deadline is the single
      # authoritative timeout.
      task =
        Task.Supervisor.async_nolink(Mydia.TaskSupervisor, fn ->
          do_request(egress, req_opts, uri.host, ip)
        end)

      case Task.yield(task, timeout) || Task.shutdown(task, :brutal_kill) do
        {:ok, result} -> result
        nil -> {:error, Error.new(:timeout, "request timed out after #{timeout}ms")}
        {:exit, reason} -> {:error, classify_exit(reason)}
      end
    end
  end

  defp do_request(egress, req_opts, host, ip) do
    case egress |> Egress.new(req_opts) |> Req.request() do
      {:ok, %Req.Response{body: {:too_large, cap}}} ->
        {:error, Error.new(:too_large, "response exceeded #{cap} bytes")}

      {:ok, %Req.Response{status: status, headers: resp_headers, body: resp_body}} ->
        {:ok, %{status: status, headers: resp_headers, body: ensure_binary(resp_body)}}

      {:error, %{__struct__: s} = err}
      when s in [Req.TransportError, Req.HTTPError, Mint.TransportError, Mint.HTTPError] ->
        {:error, classify_transport_error(err, host, ip)}

      {:error, %Mydia.Net.Proxy.VpnUnavailableError{} = exception} ->
        {:error, Error.new(:network_error, Exception.message(exception))}

      {:error, reason} ->
        {:error, Error.new(:network_error, "request failed: #{inspect(reason)}")}
    end
  end

  defp classify_exit(reason) do
    if reason |> inspect() |> String.contains?("timeout") do
      Error.new(:timeout, "connection or receive timed out")
    else
      Error.new(:network_error, "request process exited: #{inspect(reason)}")
    end
  end

  # Connect to the validated IP literal; SNI/cert/Host come from the original
  # hostname via connect_options, so no re-resolution happens.
  @doc false
  # `URI.to_string/1` brackets an IPv6 host itself, so the literal goes in bare.
  @spec pin_url(URI.t(), :inet.ip_address()) :: String.t()
  def pin_url(uri, ip) do
    %{uri | host: fmt_ip(ip), authority: nil, userinfo: nil} |> URI.to_string()
  end

  # Stream the body, halting (and flagging) once it passes the cap, so a hostile
  # or runaway server can't force unbounded buffering. Chunks accumulate as
  # iodata (a reversed list) plus a running byte count, so the cap is enforced
  # without the O(n²) binary copying that `acc <> data` would incur on large
  # responses (e.g. tens-of-MiB package downloads). The iodata is flattened to a
  # single binary once, in `do_request/1`.
  defp size_capped_collector(max_bytes) do
    fn {:data, data}, {req, resp} ->
      {iodata, size} = collector_acc(resp.body)
      new_size = size + byte_size(data)

      if new_size > max_bytes do
        {:halt, {req, %{resp | body: {:too_large, max_bytes}}}}
      else
        {:cont, {req, %{resp | body: {:iodata, [data | iodata], new_size}}}}
      end
    end
  end

  # Req seeds the body as an empty binary before the first chunk; after that the
  # collector carries its own `{:iodata, list, size}` accumulator.
  defp collector_acc({:iodata, iodata, size}), do: {iodata, size}
  defp collector_acc(_), do: {[], 0}

  defp ensure_binary(body) when is_binary(body), do: body

  defp ensure_binary({:iodata, iodata, _size}),
    do: iodata |> Enum.reverse() |> IO.iodata_to_binary()

  defp ensure_binary(_), do: ""

  defp maybe_put_body(req_opts, nil), do: req_opts
  defp maybe_put_body(req_opts, body), do: Keyword.put(req_opts, :body, body)

  # Map an HTTP method (string, case-insensitive, or atom) to the lowercase atom
  # Req/Finch expects. An explicit allowlist avoids `String.to_existing_atom/1`
  # silently coercing valid-but-unknown methods (PATCH/OPTIONS, depending on
  # which atoms happen to be loaded) into `:get` and issuing the wrong request.
  # Anything off the allowlist is rejected so the bad input surfaces to the
  # guest instead of being executed as a different verb.
  @http_methods %{
    "get" => :get,
    "head" => :head,
    "post" => :post,
    "put" => :put,
    "patch" => :patch,
    "delete" => :delete,
    "options" => :options,
    "trace" => :trace,
    "connect" => :connect
  }

  defp normalize_method(method) when is_atom(method) do
    normalize_method(Atom.to_string(method))
  end

  defp normalize_method(method) when is_binary(method) do
    downcased = String.downcase(method)

    case Map.fetch(@http_methods, downcased) do
      {:ok, atom} -> {:ok, atom}
      :error -> {:error, Error.new(:invalid_request, "unsupported HTTP method: #{method}")}
    end
  end

  defp normalize_method(other),
    do: {:error, Error.new(:invalid_request, "invalid HTTP method: #{inspect(other)}")}

  defp classify_transport_error(%{reason: :timeout}, _host, _ip),
    do: Error.new(:timeout, "connection or receive timed out")

  # An approved endpoint pinned to a private or loopback IP went direct
  # (Mydia.Net.ProxyAdapter), so only a public pinned IP can have failed at
  # the proxy. Routing on the hostname alone would blame the proxy for a
  # direct failure.
  defp classify_transport_error(err, host, ip) do
    proxy_message = if public_ip?(ip), do: Mydia.Net.Proxy.describe_error(err, host)

    case proxy_message do
      nil -> Error.new(:network_error, "transport error: #{inspect(err)}")
      msg -> Error.new(:network_error, msg)
    end
  end

  # ── Audit ─────────────────────────────────────────────────────────────────

  # Auditing must never break egress: a failure to record the event (e.g. no DB
  # connection in the caller's context) is logged and swallowed.
  # Fail closed: only the three documented values are accepted, so a typo or
  # nil can never silently record a credential-bearing URL.
  defp fetch_audit_mode!(opts) do
    case Keyword.get(opts, :audit, :full) do
      mode when mode in [:full, :redacted, false] ->
        mode

      other ->
        raise ArgumentError,
              "invalid :audit option #{inspect(other)}, expected :full, :redacted or false"
    end
  end

  defp audit(false, _url, _outcome, _duration_ms, _opts), do: :ok

  defp audit(:full, url, outcome, duration_ms, opts),
    do: write_audit(url, outcome, duration_ms, opts)

  defp audit(:redacted, url, outcome, duration_ms, opts),
    do: write_audit(redact_url(url), outcome, duration_ms, opts)

  # Auditing must never break egress, so a URL that cannot be parsed is
  # replaced rather than raised on.
  defp redact_url(url) do
    case URI.parse(url) do
      %URI{host: host} = uri when is_binary(host) and host != "" ->
        URI.to_string(%{uri | query: nil, fragment: nil, userinfo: nil, authority: nil})

      _ ->
        "[unparseable url]"
    end
  rescue
    _ -> "[unparseable url]"
  end

  defp write_audit(url, outcome, duration_ms, opts) do
    slug = Keyword.get(opts, :slug, "unknown")
    method = opts |> Keyword.get(:method, "GET") |> to_string() |> String.upcase()
    {status, severity, bytes} = audit_fields(outcome)

    Events.create_event_async(%{
      category: "plugin",
      type: "plugin.http_request",
      actor_type: :system,
      actor_id: slug,
      severity: severity,
      metadata: %{
        "slug" => slug,
        "method" => method,
        "url" => url,
        "host" => URI.parse(url).host,
        "status" => status,
        "bytes" => bytes,
        "duration_ms" => duration_ms,
        "outcome" => outcome_label(outcome)
      }
    })
  rescue
    e -> Logger.warning("plugin egress audit failed: #{Exception.message(e)}")
  end

  defp audit_fields({:ok, %{status: status, body: body}}),
    do: {status, :info, byte_size(body)}

  defp audit_fields({:error, _}), do: {nil, :warning, 0}

  defp outcome_label({:ok, _}), do: "ok"
  defp outcome_label({:error, %Error{type: type}}), do: to_string(type)
end
