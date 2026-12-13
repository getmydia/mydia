defmodule MydiaWeb.ErrorTrackerFilter do
  @moduledoc """
  Scrubs secrets from the request context ErrorTracker stores with a crash.

  ErrorTracker's Plug and Phoenix integrations record `request.path`,
  `request.query` (the raw query string), `request.params` and
  `request.headers`, and keep them for the 30-day `prune_after` window. The
  dependency already redacts the `authorization`, `cookie` and `set-cookie`
  headers; this filter covers the rest:

    * the iCal feed at `/calendar/feed/:token` carries its whole credential in
      the path, so `request.path` has everything after `/calendar/feed/`
      replaced. The route is already kept out of the request log; this keeps
      it out of ErrorTracker too.
    * `request.params` is walked recursively and the value of every sensitive
      key (per `Mydia.CrashReporter.Sanitizer.sensitive_key?/1`, so `token`,
      `api_key`, `password` and friends) is redacted.
    * `request.query` is decoded, redacted the same way and re-encoded. A
      query string that still fails to decode is replaced wholesale.
    * the `x-api-key` header is redacted.
  """

  @behaviour ErrorTracker.Filter

  alias Mydia.CrashReporter.Sanitizer

  @redacted "[REDACTED]"
  @feed_path ~r{/calendar/feed/.*}s
  @sensitive_headers ~w[x-api-key]

  @impl true
  def sanitize(context) when is_map(context) do
    context
    |> update_binary("request.path", &redact_path/1)
    |> update_binary("request.query", &redact_query/1)
    |> update_map("request.params", &redact_value(nil, &1))
    |> update_map("request.headers", &redact_headers/1)
  end

  defp update_binary(context, key, fun) do
    case context do
      %{^key => value} when is_binary(value) -> Map.put(context, key, fun.(value))
      _ -> context
    end
  end

  defp update_map(context, key, fun) do
    case context do
      %{^key => value} when is_map(value) -> Map.put(context, key, fun.(value))
      _ -> context
    end
  end

  defp redact_path(path),
    do: Regex.replace(@feed_path, path, "/calendar/feed/" <> @redacted)

  defp redact_query(query) do
    query
    |> URI.decode_query()
    |> then(&redact_value(nil, &1))
    |> URI.encode_query()
  rescue
    # Malformed percent-encoding: keep nothing rather than risk a secret.
    _ -> @redacted
  end

  defp redact_headers(headers) do
    Map.new(headers, fn {name, value} ->
      if name in @sensitive_headers, do: {name, @redacted}, else: {name, value}
    end)
  end

  # Redacts the value under a sensitive key, however deeply it is nested.
  defp redact_value(key, value) when is_binary(key) do
    if Sanitizer.sensitive_key?(key), do: @redacted, else: redact_value(nil, value)
  end

  defp redact_value(nil, %{__struct__: _} = value), do: value

  defp redact_value(nil, value) when is_map(value) do
    Map.new(value, fn {k, v} -> {k, redact_value(to_key(k), v)} end)
  end

  defp redact_value(nil, value) when is_list(value), do: Enum.map(value, &redact_value(nil, &1))
  defp redact_value(_key, value), do: value

  defp to_key(k) when is_binary(k), do: k
  defp to_key(k) when is_atom(k), do: Atom.to_string(k)
  defp to_key(_), do: nil
end
