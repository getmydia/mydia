defmodule MydiaWeb.CustomThemeControllerTest do
  use MydiaWeb.ConnCase, async: false

  import Mydia.AccountsFixtures

  alias Mydia.Accounts.CustomThemes

  @css """
  @plugin "daisyui/theme" {
    name: "Harbor Dusk";
    default: false;
    prefersdark: false;
    color-scheme: dark;
    --color-base-100: oklch(25% 0.02 240);
    --color-base-200: oklch(22% 0.03 240);
    --color-base-300: oklch(19% 0.04 240);
    --color-base-content: oklch(90% 0.05 240);
    --color-primary: oklch(65% 0.2 240);
    --color-primary-content: oklch(98% 0.01 240);
    --radius-selector: 1rem;
    --radius-field: 0.25rem;
    --border: 1px;
    --depth: 1;
    --noise: 0;
  }
  """

  setup do
    CustomThemes.reset_cache()
    on_exit(&CustomThemes.reset_cache/0)
    {:ok, theme} = CustomThemes.import(@css)
    %{theme: theme}
  end

  describe "as an admin" do
    setup %{conn: conn} do
      %{conn: log_in_user(conn, admin_user_fixture())}
    end

    test "downloads the theme", %{conn: conn, theme: theme} do
      conn = get(conn, ~p"/admin/themes/#{theme.slug}/export.css")

      assert response(conn, 200) =~ ~s(name: "Harbor Dusk";)
      assert get_resp_header(conn, "content-type") |> hd() =~ "text/css"

      assert get_resp_header(conn, "content-disposition") ==
               [~s(attachment; filename="harbor-dusk.css")]
    end

    test "an unknown slug is 404", %{conn: conn} do
      assert conn |> get(~p"/admin/themes/nope/export.css") |> response(404)
    end
  end

  test "a non-admin is refused", %{conn: conn, theme: theme} do
    conn = conn |> log_in_user(user_fixture()) |> get(~p"/admin/themes/#{theme.slug}/export.css")
    assert redirected_to(conn) == "/"
  end
end
