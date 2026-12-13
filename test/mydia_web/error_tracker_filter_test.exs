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

  test "redacts sensitive keys nested in params and keeps other params" do
    context = %{
      "request.params" => %{
        "view" => "week",
        "user" => %{"name" => "sam", "api_key" => "k-123"},
        "items" => [%{"token" => "t-1", "id" => "7"}]
      }
    }

    assert ErrorTrackerFilter.sanitize(context)["request.params"] == %{
             "view" => "week",
             "user" => %{"name" => "sam", "api_key" => "[REDACTED]"},
             "items" => [%{"token" => "[REDACTED]", "id" => "7"}]
           }
  end

  test "redacts sensitive keys in the raw query string" do
    context = %{"request.query" => "view=week&api_key=k-123&token=t-1"}

    query = ErrorTrackerFilter.sanitize(context)["request.query"]

    assert URI.decode_query(query) ==
             %{"view" => "week", "api_key" => "[REDACTED]", "token" => "[REDACTED]"}

    refute query =~ "k-123"
    refute query =~ "t-1"
  end

  test "a malformed query string does not crash the filter" do
    context = %{"request.query" => "token=%ZZ&a=%"}

    query = ErrorTrackerFilter.sanitize(context)["request.query"]

    assert is_binary(query)
    refute query =~ "token=%ZZ"
  end

  test "redacts the x-api-key header and keeps the others" do
    context = %{"request.headers" => %{"x-api-key" => "k-123", "accept" => "text/html"}}

    assert ErrorTrackerFilter.sanitize(context)["request.headers"] ==
             %{"x-api-key" => "[REDACTED]", "accept" => "text/html"}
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
