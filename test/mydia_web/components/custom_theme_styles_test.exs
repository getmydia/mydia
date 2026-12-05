defmodule MydiaWeb.CustomThemeStylesTest do
  use MydiaWeb.ConnCase, async: false

  import Mydia.AccountsFixtures
  import Phoenix.LiveViewTest

  alias Mydia.Accounts.CustomThemes
  alias Mydia.Repo
  alias MydiaWeb.Layouts

  @css Mydia.ThemeFixtures.theme_css()

  setup do
    CustomThemes.reset_cache()
    on_exit(&CustomThemes.reset_cache/0)
    # A user must exist, otherwise the router redirects to first-run setup.
    _user = user_fixture()
    :ok
  end

  test "renders a rule per theme on a logged-out page", %{conn: conn} do
    {:ok, _} = CustomThemes.import(@css)
    html = conn |> get(~p"/auth/login") |> html_response(200)

    assert html =~
             ~s|[data-theme="custom-harbor-dusk"]{color-scheme:dark;--color-base-100:oklch(25% 0.02 240);|

    assert html =~ ~s(id="custom-themes-css")
  end

  defp html_attr(html, name) do
    html |> LazyHTML.from_document() |> LazyHTML.query("html") |> LazyHTML.attribute(name)
  end

  test "<html> lists the custom themes that have CSS, and drops a deleted one", %{conn: conn} do
    {:ok, _} = CustomThemes.import(@css)
    {:ok, gone} = CustomThemes.import(String.replace(@css, "Harbor Dusk", "Quay Night"))
    {:ok, _} = CustomThemes.delete(gone)

    html = conn |> get(~p"/auth/login") |> html_response(200)
    assert html_attr(html, "data-custom-dark-themes") == ["custom-harbor-dusk"]
    assert html_attr(html, "data-custom-light-themes") == []
  end

  test "<html> lists custom themes under their own scheme", %{conn: conn} do
    {:ok, _} = CustomThemes.import(@css)

    light =
      @css
      |> String.replace("Harbor Dusk", "Quay Morning")
      |> String.replace("color-scheme: dark;", "color-scheme: light;")

    {:ok, _} = CustomThemes.import(light)

    html = conn |> get(~p"/auth/login") |> html_response(200)
    assert html_attr(html, "data-custom-dark-themes") == ["custom-harbor-dusk"]
    assert html_attr(html, "data-custom-light-themes") == ["custom-quay-morning"]
  end

  test "<html> omits the list without custom themes, and skips a malformed slug", %{conn: conn} do
    html = conn |> get(~p"/auth/login") |> html_response(200)
    assert html_attr(html, "data-custom-dark-themes") == []

    {:ok, t} = CustomThemes.import(@css)
    Repo.update!(Ecto.Changeset.change(t, slug: "Bad Slug"))
    CustomThemes.reset_cache()
    html = build_conn() |> get(~p"/auth/login") |> html_response(200)
    assert html_attr(html, "data-custom-dark-themes") == []
  end

  test "the pre-paint script checks each remembered slot against its own scheme", %{conn: conn} do
    html = conn |> get(~p"/auth/login") |> html_response(200)
    assert html =~ "data-custom-light-themes"
    assert html =~ "data-custom-dark-themes"
    assert html =~ "lightIds.includes(m.light)"
    assert html =~ "darkIds.includes(m.dark)"
  end

  test "renders nothing without custom themes", %{conn: conn} do
    html = conn |> get(~p"/auth/login") |> html_response(200)
    refute html =~ "custom-themes-css"
  end

  test "drops a stored value that no longer validates" do
    {:ok, t} = CustomThemes.import(@css)

    Repo.update!(
      Ecto.Changeset.change(t, variables: Map.put(t.variables, "--color-primary", "red;}body{x"))
    )

    CustomThemes.reset_cache()
    html = render_component(&Layouts.custom_theme_styles/1, %{})
    refute html =~ "body{"
    assert html =~ "--color-base-100"
    refute html =~ "--color-primary:"
  end

  test "skips a theme with a malformed slug" do
    {:ok, t} = CustomThemes.import(@css)
    Repo.update!(Ecto.Changeset.change(t, slug: "x\"]{}</style><b"))
    CustomThemes.reset_cache()
    refute render_component(&Layouts.custom_theme_styles/1, %{}) =~ "custom-themes-css"
  end

  test "custom_theme_declarations/2" do
    vars = %{
      "--depth" => "1",
      "--color-primary" => "#fff",
      "--color-nope" => "#fff",
      "--noise" => "1\n"
    }

    assert Layouts.custom_theme_declarations("dark", vars) ==
             "color-scheme:dark;--color-primary:#fff;--depth:1;"

    assert Layouts.custom_theme_declarations("bogus", %{"--depth" => "0"}) == "--depth:0;"
  end
end
