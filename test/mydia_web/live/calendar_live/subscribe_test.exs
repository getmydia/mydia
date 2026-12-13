defmodule MydiaWeb.CalendarLive.SubscribeTest do
  use MydiaWeb.ConnCase, async: false

  import Phoenix.LiveViewTest
  import Mydia.AccountsFixtures

  alias Mydia.Accounts.CalendarFeeds

  @url_regex ~r"/calendar/feed/([A-Za-z0-9_-]{43})\.ics$"

  setup %{conn: conn} do
    user = admin_user_fixture()
    %{conn: log_in_user(conn, user), user: user}
  end

  defp feed_token(view) do
    value =
      view
      |> element("#feed-url")
      |> render()
      |> LazyHTML.from_fragment()
      |> LazyHTML.attribute("value")
      |> hd()

    [_, token] = Regex.run(@url_regex, value)
    {value, token}
  end

  test "the header has a Subscribe button and the modal offers Generate", %{conn: conn} do
    {:ok, view, _} = live(conn, ~p"/calendar")

    assert has_element?(view, "#calendar-subscribe")
    assert has_element?(view, "#calendar-subscribe-modal #feed-generate")
    refute has_element?(view, "#feed-url")
    refute has_element?(view, "#feed-regenerate")
  end

  test "Subscribe opens the dialog and Escape closes it", %{conn: conn} do
    {:ok, view, _} = live(conn, ~p"/calendar")
    refute has_element?(view, "#calendar-subscribe-modal[open]")
    refute has_element?(view, "#calendar-subscribe-layer[phx-window-keydown]")

    view |> element("#calendar-subscribe") |> render_click()
    assert has_element?(view, "#calendar-subscribe-modal[open]")

    view |> element("#calendar-subscribe-layer") |> render_keydown(%{"key" => "Escape"})
    refute has_element?(view, "#calendar-subscribe-modal[open]")
    refute has_element?(view, "#calendar-subscribe-layer[phx-window-keydown]")
  end

  test "the close button still closes the dialog", %{conn: conn} do
    {:ok, view, _} = live(conn, ~p"/calendar")
    view |> element("#calendar-subscribe") |> render_click()

    view |> element("#calendar-subscribe-modal .modal-box button.btn-circle") |> render_click()
    refute has_element?(view, "#calendar-subscribe-modal[open]")
  end

  test "two Generates in a row leave the first link working", %{conn: conn, user: user} do
    {:ok, view, _} = live(conn, ~p"/calendar")
    {:ok, other, _} = live(conn, ~p"/calendar")

    view |> element("#feed-generate") |> render_click()
    {_, token} = feed_token(view)

    other |> element("#feed-generate") |> render_click()

    assert {:ok, %{id: id}} = CalendarFeeds.verify(token)
    assert id == user.id
    refute has_element?(other, "#feed-url")
    assert has_element?(other, "#feed-regenerate")
  end

  test "generating shows a copyable URL whose token verifies", %{conn: conn, user: user} do
    {:ok, view, _} = live(conn, ~p"/calendar")

    view |> element("#feed-generate") |> render_click()

    {url, token} = feed_token(view)
    assert String.starts_with?(url, "http")
    assert {:ok, %{id: id}} = CalendarFeeds.verify(token)
    assert id == user.id
    assert has_element?(view, ~s|#feed-copy[data-href="#{url}"]|)
    assert has_element?(view, "#feed-regenerate")
    assert has_element?(view, "#feed-disable")
    refute has_element?(view, "#feed-generate")
  end

  test "the URL uses the browser's origin, not the endpoint's host", %{conn: conn} do
    {:ok, view, _} = live(conn, "http://nas.lan:4000/calendar")

    view |> element("#feed-generate") |> render_click()

    {url, _token} = feed_token(view)
    assert String.starts_with?(url, "http://nas.lan:4000/calendar/feed/")
  end

  test "Generate from a stale tab never rotates an enabled token", %{conn: conn, user: user} do
    {:ok, view, _} = live(conn, ~p"/calendar")
    assert has_element?(view, "#feed-generate")

    # Enabled elsewhere (another tab or device) after this page loaded.
    {:ok, token} = CalendarFeeds.rotate(user)

    view |> element("#feed-generate") |> render_click()

    assert {:ok, _} = CalendarFeeds.verify(token)
    assert has_element?(view, "#feed-regenerate")
    assert has_element?(view, "#feed-disable")
    refute has_element?(view, "#feed-url")
  end

  test "regenerating changes the URL and revokes the old token", %{conn: conn} do
    {:ok, view, _} = live(conn, ~p"/calendar")
    view |> element("#feed-generate") |> render_click()
    {url1, token1} = feed_token(view)

    view |> element("#feed-regenerate") |> render_click()
    {url2, token2} = feed_token(view)

    refute url1 == url2
    assert CalendarFeeds.verify(token1) == :error
    assert {:ok, _} = CalendarFeeds.verify(token2)
  end

  test "disabling hides the URL and turns the feed off", %{conn: conn, user: user} do
    {:ok, view, _} = live(conn, ~p"/calendar")
    view |> element("#feed-generate") |> render_click()
    {_, token} = feed_token(view)

    view |> element("#feed-disable") |> render_click()

    refute has_element?(view, "#feed-url")
    assert has_element?(view, "#feed-generate")
    refute CalendarFeeds.enabled?(user)
    assert CalendarFeeds.verify(token) == :error
  end

  test "a fresh mount with an enabled token does not reveal the URL", %{conn: conn, user: user} do
    {:ok, _token} = CalendarFeeds.rotate(user)

    {:ok, view, _} = live(conn, ~p"/calendar")

    refute has_element?(view, "#feed-url")
    refute has_element?(view, "#feed-generate")
    assert has_element?(view, "#feed-regenerate")
    assert has_element?(view, "#feed-disable")
  end
end
