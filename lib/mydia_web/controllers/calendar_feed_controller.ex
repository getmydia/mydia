defmodule MydiaWeb.CalendarFeedController do
  @moduledoc """
  Serves a user's calendar as an iCal feed at `/calendar/feed/:token`.

  Calendar apps poll this URL with no cookie and no Authorization header, so
  the token in the path (see `Mydia.Accounts.CalendarFeeds`) is the only
  credential. The route runs through no pipeline, and this controller is the
  only thing that accepts the token.

  An unknown, rotated or revoked token gets the same empty 404, so the
  response never says whether a token once existed. Each miss counts against
  the client IP in `Mydia.Accounts.ApiKeyRateLimiter`; a valid token never
  does, so a subscribed calendar polling its own feed is never limited by it.
  """

  use MydiaWeb, :controller

  alias Mydia.Accounts
  alias Mydia.Accounts.{ApiKeyRateLimiter, CalendarFeeds, Scope, UserPreference}
  alias Mydia.Media
  alias MydiaWeb.Calendar.ICS

  @days_back 30
  @days_ahead 180

  def show(conn, %{"token" => token}) do
    bucket = "calendar_feed_ip:#{client_ip(conn)}"

    with :ok <- ApiKeyRateLimiter.check_rate_limit(bucket),
         {:ok, user} <- CalendarFeeds.verify(strip_extension(token)) do
      serve(conn, user)
    else
      {:error, :rate_limited} ->
        send_resp(conn, 429, "")

      :error ->
        ApiKeyRateLimiter.record_failed_attempt(bucket)
        send_resp(conn, 404, "")
    end
  end

  defp serve(conn, user) do
    pref = Accounts.get_user_preference!(user)

    # No browser locale here, so the user's interface language or English.
    locale = Mydia.Locale.with_preference(UserPreference.interface_language(pref), nil)
    Gettext.put_locale(MydiaWeb.Gettext, locale)

    today =
      Mydia.TimeDisplay.for_user(pref, locale).time_zone
      |> DateTime.now!()
      |> DateTime.to_date()

    range = Date.range(Date.add(today, -@days_back), Date.add(today, @days_ahead))

    entries =
      Media.list_calendar_entries(Scope.for_user(user), range,
        type: :all,
        monitored_only: true,
        today: today
      )

    body =
      ICS.encode(entries,
        host: MydiaWeb.Endpoint.host(),
        url_fun: &url(~p"/media/#{&1.media_item_id}")
      )

    conn
    |> put_resp_content_type("text/calendar", "utf-8")
    |> put_resp_header("cache-control", "private, max-age=900")
    |> send_resp(200, body)
  end

  # Some calendar apps only subscribe to URLs that end in `.ics`.
  defp strip_extension(token), do: String.replace_suffix(token, ".ics", "")

  defp client_ip(conn), do: conn.remote_ip |> :inet.ntoa() |> to_string()
end
