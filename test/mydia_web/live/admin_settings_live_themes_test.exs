defmodule MydiaWeb.AdminSettingsLive.ThemesTest do
  # Custom themes are cached in :persistent_term, which is global, so this
  # module must be sync and reset the cache around every test.
  use MydiaWeb.ConnCase, async: false

  import Phoenix.LiveViewTest
  import Mydia.AccountsFixtures

  alias Mydia.Accounts.CustomTheme
  alias Mydia.Accounts.CustomThemes
  alias Mydia.Accounts.UserPreference
  alias Mydia.Repo

  @css Mydia.ThemeFixtures.theme_css()

  @css_light String.replace(@css, "color-scheme: dark;", "color-scheme: light;")

  setup %{conn: conn} do
    start_supervised!(Mydia.Indexers.Health)
    CustomThemes.reset_cache()
    on_exit(&CustomThemes.reset_cache/0)

    %{conn: log_in_user(conn, admin_user_fixture())}
  end

  defp open_import(conn) do
    {:ok, view, _html} = live(conn, ~p"/admin/settings")
    view |> element("#import-theme-button") |> render_click()
    view
  end

  test "lists custom themes with export links", %{conn: conn} do
    {:ok, _} = CustomThemes.import(@css)
    {:ok, view, _html} = live(conn, ~p"/admin/settings")

    assert has_element?(view, "#custom-themes")
    assert has_element?(view, "#custom-theme-harbor-dusk", "Harbor Dusk")

    assert has_element?(
             view,
             ~s(#export-theme-harbor-dusk[href="/admin/themes/harbor-dusk/export.css"])
           )
  end

  test "pasting valid CSS shows a preview and saves", %{conn: conn} do
    view = open_import(conn)

    view |> form("#import-theme-form", theme: %{css: @css}) |> render_change()
    assert has_element?(view, ~s(#import-theme-preview[data-theme="custom-harbor-dusk"]))

    assert has_element?(
             view,
             ~s|#import-theme-preview[style*="--color-primary:oklch(65% 0.2 240)"]|
           )

    html = view |> form("#import-theme-form", theme: %{css: @css}) |> render_submit()

    assert html =~ "Imported Harbor Dusk"
    refute has_element?(view, "#import-theme-form")
    assert has_element?(view, "#custom-theme-harbor-dusk")
    assert [%CustomTheme{slug: "harbor-dusk"}] = CustomThemes.list()
  end

  test "parse errors are listed and nothing is saved", %{conn: conn} do
    view = open_import(conn)

    view |> form("#import-theme-form", theme: %{css: "nonsense"}) |> render_change()
    assert has_element?(view, "#import-theme-errors")
    refute has_element?(view, "#import-theme-preview")

    view |> form("#import-theme-form", theme: %{css: "nonsense"}) |> render_submit()
    assert has_element?(view, "#import-theme-errors")
    assert CustomThemes.list() == []
  end

  test "a label too long to store is listed as an error", %{conn: conn} do
    view = open_import(conn)
    css = String.replace(@css, "Harbor Dusk", String.duplicate("a", 61))

    view |> form("#import-theme-form", theme: %{css: css}) |> render_submit()

    assert has_element?(view, "#import-theme-errors")
    assert CustomThemes.list() == []
  end

  test "ignored properties are listed", %{conn: conn} do
    view = open_import(conn)
    css = String.replace(@css, "color-scheme: dark;", "color-scheme: dark;\n  font-family: x;")

    html = view |> form("#import-theme-form", theme: %{css: css}) |> render_change()

    assert has_element?(view, "#import-theme-ignored")
    assert html =~ "font-family"
  end

  test "a collision asks, and replace overwrites", %{conn: conn} do
    {:ok, _} = CustomThemes.import(@css)
    view = open_import(conn)

    view |> form("#import-theme-form", theme: %{css: @css_light}) |> render_submit()
    assert has_element?(view, "#import-theme-collision")
    assert CustomThemes.get_by_slug("harbor-dusk").scheme == "dark"

    html = view |> element("#import-theme-collision button", "Replace") |> render_click()

    assert html =~ "Imported Harbor Dusk"
    refute has_element?(view, "#import-theme-form")
    assert CustomThemes.get_by_slug("harbor-dusk").scheme == "light"
    assert length(CustomThemes.list()) == 1
  end

  test "uploading a .css file imports it", %{conn: conn} do
    view = open_import(conn)

    file =
      file_input(view, "#import-theme-form", :theme_file, [
        %{name: "harbor.css", content: @css, type: "text/css"}
      ])

    assert has_element?(view, "textarea#import-theme-css-0")
    render_upload(file, "harbor.css")
    # A new id, so a focused textarea is replaced and shows the file.
    assert has_element?(view, "textarea#import-theme-css-1")
    html = view |> form("#import-theme-form") |> render_submit()

    assert html =~ "Imported Harbor Dusk"
    assert has_element?(view, "#custom-theme-harbor-dusk")
  end

  test "a chosen file replaces the pasted text in both the preview and the save",
       %{conn: conn} do
    view = open_import(conn)
    pasted = String.replace(@css, "Harbor Dusk", "Quay Night")

    view |> form("#import-theme-form", theme: %{css: pasted}) |> render_change()
    assert has_element?(view, ~s(#import-theme-preview[data-theme="custom-quay-night"]))

    file =
      file_input(view, "#import-theme-form", :theme_file, [
        %{name: "harbor.css", content: @css, type: "text/css"}
      ])

    render_upload(file, "harbor.css")
    assert has_element?(view, ~s(#import-theme-preview[data-theme="custom-harbor-dusk"]))

    html = view |> form("#import-theme-form") |> render_submit()

    assert html =~ "Imported Harbor Dusk"
    assert [%CustomTheme{slug: "harbor-dusk"}] = CustomThemes.list()
  end

  test "an upload wins over a stale textarea value the browser still submits",
       %{conn: conn} do
    view = open_import(conn)
    pasted = String.replace(@css, "Harbor Dusk", "Quay Night")

    view |> form("#import-theme-form", theme: %{css: pasted}) |> render_change()

    file =
      file_input(view, "#import-theme-form", :theme_file, [
        %{name: "harbor.css", content: @css, type: "text/css"}
      ])

    render_upload(file, "harbor.css")
    assert has_element?(view, ~s(#import-theme-preview[data-theme="custom-harbor-dusk"]))

    # A focused textarea keeps its old browser value, so the submit carries it.
    view |> form("#import-theme-form", theme: %{css: pasted}) |> render_submit()

    assert [%CustomTheme{slug: "harbor-dusk"}] = CustomThemes.list()
  end

  test "text edited after an upload is what gets previewed and saved", %{conn: conn} do
    view = open_import(conn)
    edited = String.replace(@css, "Harbor Dusk", "Quay Night")

    file =
      file_input(view, "#import-theme-form", :theme_file, [
        %{name: "harbor.css", content: @css, type: "text/css"}
      ])

    render_upload(file, "harbor.css")
    view |> form("#import-theme-form", theme: %{css: edited}) |> render_change()
    assert has_element?(view, ~s(#import-theme-preview[data-theme="custom-quay-night"]))

    view |> form("#import-theme-form", theme: %{css: edited}) |> render_submit()

    assert [%CustomTheme{slug: "quay-night"}] = CustomThemes.list()
  end

  test "a rejected upload shows its error and does not break saving", %{conn: conn} do
    view = open_import(conn)

    file =
      file_input(view, "#import-theme-form", :theme_file, [
        %{name: "huge.css", content: String.duplicate("a", 70_000), type: "text/css"}
      ])

    assert {:error, [[_ref, :too_large]]} = render_upload(file, "huge.css")
    assert render(view) =~ "larger than 64 KB"

    view |> element(~s(button[id^="cancel-theme-upload-"])) |> render_click()
    refute render(view) =~ "larger than 64 KB"

    html = view |> form("#import-theme-form", theme: %{css: @css}) |> render_submit()
    assert html =~ "Imported Harbor Dusk"
  end

  test "a file that is not UTF-8 is refused without touching the textarea", %{conn: conn} do
    view = open_import(conn)

    file =
      file_input(view, "#import-theme-form", :theme_file, [
        %{name: "bad.css", content: <<0xFF, 0xFE, 0x00>>, type: "text/css"}
      ])

    render_upload(file, "bad.css")

    assert has_element?(view, "#import-theme-errors", "not UTF-8")
    assert has_element?(view, "textarea#import-theme-css-0")
    refute has_element?(view, "#import-theme-preview")
  end

  test "rename changes the label", %{conn: conn} do
    {:ok, _} = CustomThemes.import(@css)
    {:ok, view, _html} = live(conn, ~p"/admin/settings")

    view
    |> form("#rename-theme-form-harbor-dusk", theme: %{label: "Quay Night"})
    |> render_submit()

    assert has_element?(view, "#custom-theme-harbor-dusk", "Quay Night")
    assert CustomThemes.get_by_slug("harbor-dusk").label == "Quay Night"
  end

  test "an empty rename is refused", %{conn: conn} do
    {:ok, _} = CustomThemes.import(@css)
    {:ok, view, _html} = live(conn, ~p"/admin/settings")

    view
    |> form("#rename-theme-form-harbor-dusk", theme: %{label: ""})
    |> render_submit()

    assert CustomThemes.get_by_slug("harbor-dusk").label == "Harbor Dusk"
  end

  test "delete confirmation shows how many users picked it", %{conn: conn} do
    {:ok, theme} = CustomThemes.import(@css)
    id = CustomTheme.theme_id(theme)

    for _ <- 1..2 do
      Repo.insert!(%UserPreference{
        user_id: user_fixture().id,
        preferences: %{"dark_theme" => id}
      })
    end

    {:ok, view, _html} = live(conn, ~p"/admin/settings")

    confirm =
      view
      |> element("#delete-theme-harbor-dusk")
      |> render()
      |> LazyHTML.from_fragment()
      |> LazyHTML.attribute("data-confirm")

    assert [text] = confirm
    assert text =~ "2"

    view |> element("#delete-theme-harbor-dusk") |> render_click()

    refute has_element?(view, "#custom-theme-harbor-dusk")
    assert CustomThemes.list() == []
  end
end
