defmodule MydiaWeb.ErrorTrackerFilterTest do
  use ExUnit.Case, async: true

  alias MydiaWeb.ErrorTrackerFilter

  @token "Zm9vYmFyYmF6cXV4cXV1eHF1dXhxdXV4cXV1eHF1dXg"

  test "redacts the token from a feed request's path and params" do
    context = %{
      "request.path" => "/calendar/feed/#{@token}.ics",
      "request.params" => %{"token" => "#{@token}.ics"},
      "request.method" => "GET"
    }

    sanitized = ErrorTrackerFilter.sanitize(context)

    assert sanitized["request.path"] == "/calendar/feed/[REDACTED]"
    assert sanitized["request.params"] == %{"token" => "[REDACTED]"}
    assert sanitized["request.method"] == "GET"
    refute inspect(sanitized) =~ @token
  end

  test "redacts a token param on any route" do
    context = %{
      "request.path" => "/reset",
      "request.params" => %{"token" => "s3cret", "a" => "b"}
    }

    assert ErrorTrackerFilter.sanitize(context)["request.params"] ==
             %{"token" => "[REDACTED]", "a" => "b"}
  end

  test "leaves other paths, unfetched params and non-request contexts alone" do
    other = %{"request.path" => "/calendar", "request.params" => %{"view" => "week"}}
    assert ErrorTrackerFilter.sanitize(other) == other

    unfetched = %{"request.path" => "/health", "request.params" => nil}
    assert ErrorTrackerFilter.sanitize(unfetched) == unfetched

    job = %{"job.worker" => "Mydia.Jobs.Example"}
    assert ErrorTrackerFilter.sanitize(job) == job
  end

  test "is the configured ErrorTracker filter" do
    assert Application.get_env(:error_tracker, :filter) == ErrorTrackerFilter
  end
end
