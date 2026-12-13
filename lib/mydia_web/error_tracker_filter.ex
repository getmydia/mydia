defmodule MydiaWeb.ErrorTrackerFilter do
  @moduledoc """
  Scrubs secrets from the request context ErrorTracker stores with a crash.

  ErrorTracker's Plug and Phoenix integrations record `request.path` and
  `request.params`, and keep them for the 30-day `prune_after` window. The iCal
  feed at `/calendar/feed/:token` carries its whole credential in the path, so
  a crash while serving it would otherwise leave a working feed URL in the
  error table (and in any crash report built from it). The route is already
  kept out of the request log; this keeps it out of ErrorTracker too.
  """

  @behaviour ErrorTracker.Filter

  @redacted "[REDACTED]"
  @feed_path ~r{/calendar/feed/.*}s

  @impl true
  def sanitize(context) when is_map(context) do
    context
    |> redact_path("request.path")
    |> redact_params("request.params")
  end

  defp redact_path(context, key) do
    case context do
      %{^key => path} when is_binary(path) ->
        Map.put(context, key, Regex.replace(@feed_path, path, "/calendar/feed/" <> @redacted))

      _ ->
        context
    end
  end

  defp redact_params(context, key) do
    case context do
      %{^key => %{"token" => _} = params} ->
        Map.put(context, key, Map.put(params, "token", @redacted))

      _ ->
        context
    end
  end
end
