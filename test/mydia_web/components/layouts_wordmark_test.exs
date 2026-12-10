defmodule MydiaWeb.LayoutsWordmarkTest do
  @moduledoc """
  The app shell shows the drawn wordmark, never the name typed in a font
  (design/brand/README.md, "Wordmark"), and still announces "Mydia" as the
  heading to screen readers.
  """
  use MydiaWeb.ConnCase, async: false

  import Phoenix.LiveViewTest
  import Mydia.AccountsFixtures

  alias MydiaWeb.Layouts

  describe "wordmark/1" do
    test "draws the brand paths in the current text colour" do
      html = render_component(&Layouts.wordmark/1, class: "h-6")

      assert html =~ ~s|viewBox="0 0 610 230"|
      assert html =~ ~s|stroke="currentColor"|
      assert html =~ ~s|aria-hidden="true"|
      assert html =~ "h-6"
      refute html =~ "#0f172a"
    end
  end

  describe "app shell" do
    setup %{conn: conn} do
      {:ok, conn: log_in_user(conn, user_fixture(%{role: "admin"}))}
    end

    test "the sidebar and mobile header carry the wordmark under a readable heading",
         %{conn: conn} do
      {:ok, view, _html} = live(conn, ~p"/calendar")

      for header <- ["#sidebar-brand", "#mobile-header"] do
        assert has_element?(view, "#{header} h1 .sr-only", "Mydia")
        assert has_element?(view, ~s|#{header} h1 svg[aria-hidden="true"]|)
      end
    end
  end
end
