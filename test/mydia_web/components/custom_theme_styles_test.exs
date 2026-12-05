defmodule MydiaWeb.CustomThemeStylesTest do
  use MydiaWeb.ConnCase, async: false

  import Mydia.AccountsFixtures
  import Phoenix.LiveViewTest

  alias Mydia.Accounts.CustomThemes
  alias Mydia.Repo
  alias MydiaWeb.Layouts

  @css """
  @plugin "daisyui/theme" {
    name: "Harbor Dusk";
    color-scheme: dark;
    --color-base-100: oklch(25% 0.02 240);
    --color-base-200: oklch(22% 0.03 240);
    --color-base-content: oklch(90% 0.05 240);
    --color-primary: oklch(65% 0.2 240);
    --depth: 1;
  }
  """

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
    refute html =~ "--color-primary"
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
