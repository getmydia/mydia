defmodule MydiaWeb.CalendarFeedControllerTest do
  use MydiaWeb.ConnCase, async: true

  import Mydia.AccountsFixtures
  import Mydia.MediaFixtures

  alias Mydia.Accounts
  alias Mydia.Accounts.{ApiKeyRateLimiter, CalendarFeeds}

  # Each test gets its own client address, so rate-limit buckets recorded by
  # one test's 404s never leak into another running concurrently.
  defp fresh_conn do
    n = System.unique_integer([:positive])

    %{
      build_conn()
      | remote_ip: {10, rem(div(n, 65_536), 256), rem(div(n, 256), 256), rem(n, 256)}
    }
  end

  defp ip_bucket(conn) do
    {a, b, c, d} = conn.remote_ip
    "calendar_feed_ip:#{a}.#{b}.#{c}.#{d}"
  end

  # The controller derives today from the user's zone; the default preference
  # falls back to the instance zone, so compute it the same way here.
  defp today_for(user) do
    Accounts.get_user_preference!(user)
    |> Mydia.TimeDisplay.for_user("en")
    |> Map.fetch!(:time_zone)
    |> DateTime.now!()
    |> DateTime.to_date()
  end

  defp aired(show, date, attrs \\ %{}) do
    episode_fixture(Map.merge(%{media_item_id: show.id, season_number: 1, air_date: date}, attrs))
  end

  defp feed(conn, token), do: get(conn, "/calendar/feed/#{token}")

  setup do
    user = user_fixture()
    {:ok, token} = CalendarFeeds.rotate(user)
    %{user: user, token: token, today: today_for(user)}
  end

  test "serves an ICS feed for a valid token without a session", ctx do
    show = media_item_fixture(%{type: "tv_show", title: "The Copper Orchard"})
    episode = aired(show, Date.add(ctx.today, 3), %{title: "Seedfall"})

    conn = feed(fresh_conn(), ctx.token)

    assert conn.status == 200
    assert [content_type] = get_resp_header(conn, "content-type")
    assert content_type =~ "text/calendar"
    assert content_type =~ "charset=utf-8"
    assert get_resp_header(conn, "cache-control") == ["private, max-age=900"]
    assert get_resp_header(conn, "set-cookie") == []
    assert conn.resp_body =~ "UID:mydia-episode-#{episode.id}@"
    assert String.starts_with?(conn.resp_body, "BEGIN:VCALENDAR\r\n")
  end

  test "accepts a trailing .ics on the token", ctx do
    show = media_item_fixture(%{type: "tv_show", title: "The Copper Orchard"})
    episode = aired(show, ctx.today)

    conn = feed(fresh_conn(), ctx.token <> ".ics")

    assert conn.status == 200
    assert conn.resp_body =~ "UID:mydia-episode-#{episode.id}@"
  end

  test "covers today - 30 through today + 180, monitored only", ctx do
    show = media_item_fixture(%{type: "tv_show", title: "The Copper Orchard"})
    oldest = aired(show, Date.add(ctx.today, -30))
    latest = aired(show, Date.add(ctx.today, 180))
    too_old = aired(show, Date.add(ctx.today, -31))
    too_far = aired(show, Date.add(ctx.today, 181))
    unmonitored = aired(show, Date.add(ctx.today, 2), %{monitored: false})

    body = feed(fresh_conn(), ctx.token).resp_body

    assert body =~ "UID:mydia-episode-#{oldest.id}@"
    assert body =~ "UID:mydia-episode-#{latest.id}@"
    refute body =~ "UID:mydia-episode-#{too_old.id}@"
    refute body =~ "UID:mydia-episode-#{too_far.id}@"
    refute body =~ "UID:mydia-episode-#{unmonitored.id}@"
  end

  test "includes a monitored movie by release date and links its media page", ctx do
    movie =
      media_item_fixture(%{
        type: "movie",
        title: "Harbor of Quiet Lanterns",
        metadata: %{
          provider_id: "#{System.unique_integer([:positive])}",
          provider: :metadata_relay,
          media_type: :movie,
          release_date: Date.add(ctx.today, 10)
        }
      })

    body = feed(fresh_conn(), ctx.token).resp_body |> String.replace("\r\n ", "")

    assert body =~ "UID:mydia-movie-#{movie.id}@"
    assert body =~ "SUMMARY:Harbor of Quiet Lanterns\r\n"
    assert body =~ "URL:http://www.example.com/media/#{movie.id}\r\n"
  end

  test "links media pages on the origin the request came in on", ctx do
    show = media_item_fixture(%{type: "tv_show", title: "The Copper Orchard"})
    _episode = aired(show, Date.add(ctx.today, 2))

    conn = get(fresh_conn(), "http://nas.lan:4000/calendar/feed/#{ctx.token}")

    urls =
      conn.resp_body
      |> String.replace("\r\n ", "")
      |> String.split("\r\n")
      |> Enum.filter(&String.starts_with?(&1, "URL:"))

    assert urls == ["URL:http://nas.lan:4000/media/#{show.id}"]
    assert conn.resp_body =~ "@#{MydiaWeb.Endpoint.host()}"
  end

  test "a restricted user's feed omits shows outside their categories" do
    allowed =
      categorized_media_item_fixture(%{type: "tv_show", title: "Lantern Fox"}, :anime_series)

    hidden =
      categorized_media_item_fixture(%{type: "tv_show", title: "The Copper Orchard"}, :tv_show)

    user = restricted_user_fixture(%{allowed_categories: ["anime_series"]})
    {:ok, token} = CalendarFeeds.rotate(user)
    today = today_for(user)

    visible = aired(allowed, today)
    restricted = aired(hidden, today)

    body = feed(fresh_conn(), token).resp_body

    assert body =~ "UID:mydia-episode-#{visible.id}@"
    refute body =~ "UID:mydia-episode-#{restricted.id}@"
    refute body =~ "The Copper Orchard"
  end

  test "an unknown token is a bare 404 and counts against the IP" do
    conn = fresh_conn()
    bucket = ip_bucket(conn)

    conn = feed(conn, "not-a-real-token")

    assert conn.status == 404
    assert conn.resp_body == ""

    # Nine more misses use up the default budget of ten.
    for _ <- 1..9, do: ApiKeyRateLimiter.record_failed_attempt(bucket)
    assert ApiKeyRateLimiter.check_rate_limit(bucket) == {:error, :rate_limited}
  end

  test "a revoked token is the same bare 404", ctx do
    :ok = CalendarFeeds.revoke(ctx.user)

    conn = feed(fresh_conn(), ctx.token)

    assert conn.status == 404
    assert conn.resp_body == ""
  end

  test "a rate-limited IP gets 429 for a bad token", ctx do
    conn = fresh_conn()
    bucket = ip_bucket(conn)
    for _ <- 1..10, do: ApiKeyRateLimiter.record_failed_attempt(bucket)

    assert feed(conn, "not-a-real-token").status == 429
    assert feed(conn, ctx.token).status == 200
  end

  test "a stale URL polled past the limit never locks out the rotated one", ctx do
    conn = fresh_conn()
    {:ok, new_token} = CalendarFeeds.rotate(ctx.user)

    statuses = for _ <- 1..11, do: feed(conn, ctx.token).status

    assert Enum.uniq(statuses) == [404, 429]
    assert feed(conn, new_token).status == 200
  end

  test "a valid token never counts against its own IP", ctx do
    conn = fresh_conn()
    bucket = ip_bucket(conn)

    for _ <- 1..15 do
      assert feed(conn, ctx.token).status == 200
    end

    assert ApiKeyRateLimiter.check_rate_limit(bucket) == :ok
  end

  test "the route runs through no pipeline and is never request-logged" do
    info = Phoenix.Router.route_info(MydiaWeb.Router, "GET", "/calendar/feed/abc.ics", "")

    assert info.plug == MydiaWeb.CalendarFeedController
    assert info.pipe_through == []
    assert info.log == false

    conn = %{build_conn() | path_info: ["calendar", "feed", "abc"]}
    assert MydiaWeb.Endpoint.log_level(conn) == false
    assert MydiaWeb.Endpoint.log_level(%{build_conn() | path_info: ["calendar"]}) == :info
  end

  test "does not accept the token as an API key elsewhere", ctx do
    conn = get(fresh_conn(), "/api/v1/media/#{Ecto.UUID.generate()}?api_key=#{ctx.token}")
    assert conn.status == 401
  end
end
