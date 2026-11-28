defmodule Mydia.Net.EgressCoverageTest do
  @moduledoc """
  Every `lib/` file that makes a Req call either tags its requests through
  `Mydia.Net.Egress` or is listed here as deliberately `:other` (an untagged
  request counts as `:other`).

  A new Req call site fails this test until it is classified: tag it with the
  category that fits its traffic, or add it to `@other` with a reason.
  """
  use ExUnit.Case, async: true

  @call ~r/\bReq\.(new|get|post|put|patch|delete|head|request|run)!?(\(|\/\d)/

  # Files and directories whose Req calls stay untagged, so they route as `:other`.
  @other [
    "lib/mydia/crash_reporter/sender.ex",
    "lib/mydia/feedback/sender.ex",
    "lib/mydia/update_check.ex",
    "lib/mydia/import_lists/provider/custom_url.ex",
    "lib/mydia/downloads/client/debrid.ex",
    "lib/mydia/downloads/client/debrid/",
    "lib/mydia/settings/quality_profiles.ex",
    "lib/mydia/net/proxy.ex",
    "lib/mydia/indexers/cardigann/bench/",
    # Developer mix tasks, run by hand outside the running app.
    "lib/mix/tasks/",
    # The tagging helpers themselves.
    "lib/mydia/net/egress.ex"
  ]

  # Files that send only requests built by `Mydia.Storage.S3.Request.new/2`,
  # which tags them `:direct` (asserted below).
  @tagged_by_builder [
    "lib/mydia/storage/s3.ex",
    "lib/mydia/storage/s3/multipart.ex"
  ]

  test "every file with a Req call is tagged or listed as :other" do
    unclassified =
      "lib/**/*.ex"
      |> Path.wildcard()
      |> Enum.reject(&(other?(&1) or &1 in @tagged_by_builder))
      |> Enum.filter(fn path ->
        source = File.read!(path)
        code_calls?(source) and not String.contains?(source, "Egress.")
      end)

    assert unclassified == [],
           """
           These files call Req without an egress category. Classify each one: tag its
           requests with Mydia.Net.Egress (:indexers, :metadata or :direct), or add it
           to @other in #{__ENV__.file} with a reason.

           #{Enum.join(unclassified, "\n")}
           """
  end

  test "S3 requests are built tagged :direct" do
    backend = %Mydia.Settings.StorageBackend{
      access_key_id: "key",
      secret_access_key: "secret",
      region: "us-east-1",
      endpoint: "http://localhost:9000",
      bucket: "bucket"
    }

    request = Mydia.Storage.S3.Request.new(backend)
    assert Mydia.Net.Egress.category(request) == :direct
  end

  defp other?(path), do: Enum.any?(@other, &String.starts_with?(path, &1))

  # Req calls in code only: comments and heredoc docs may mention `Req.get(`.
  defp code_calls?(source) do
    source
    |> strip_heredocs()
    |> String.split("\n")
    |> Enum.reject(&(&1 |> String.trim_leading() |> String.starts_with?("#")))
    |> Enum.any?(&Regex.match?(@call, &1))
  end

  defp strip_heredocs(source), do: Regex.replace(~r/"""[\s\S]*?"""/, source, "")
end
