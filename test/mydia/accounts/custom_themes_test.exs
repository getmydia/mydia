defmodule Mydia.Accounts.CustomThemesTest do
  use Mydia.DataCase, async: false

  import Mydia.AccountsFixtures

  alias Mydia.Accounts.CustomTheme
  alias Mydia.Accounts.CustomThemes
  alias Mydia.Accounts.Themes.Import
  alias Mydia.Accounts.UserPreference
  alias Mydia.Repo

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

  @css_light_variant String.replace(@css, "color-scheme: dark;", "color-scheme: light;")

  setup do
    CustomThemes.reset_cache()
    on_exit(&CustomThemes.reset_cache/0)
    :ok
  end

  test "import stores the parsed theme and list returns it" do
    assert {:ok, t} = CustomThemes.import(@css)
    assert t.slug == "harbor-dusk" and t.scheme == "dark" and t.base =~ ~r/^#[0-9a-f]{6}$/
    assert CustomTheme.theme_id(t) == "custom-harbor-dusk"
    assert [%{slug: "harbor-dusk"}] = CustomThemes.list()
    assert %CustomTheme{slug: "harbor-dusk"} = CustomThemes.get_by_slug("harbor-dusk")
    assert CustomThemes.get_by_slug("nope") == nil
  end

  test "a colliding slug needs replace" do
    {:ok, _} = CustomThemes.import(@css)

    assert {:error, :exists, %Import.Result{slug: "harbor-dusk"}} =
             CustomThemes.import(String.replace(@css, "Harbor Dusk", "harbor-dusk"))

    assert {:ok, t} = CustomThemes.import(@css_light_variant, replace: true)
    assert t.scheme == "light" and length(CustomThemes.list()) == 1
  end

  test "parse errors pass through" do
    assert {:error, [_ | _]} = CustomThemes.import("nonsense")
  end

  test "an over-long label comes back as a changeset error" do
    css = String.replace(@css, "Harbor Dusk", String.duplicate("a", 61))
    assert {:error, %Ecto.Changeset{} = cs} = CustomThemes.import(css)
    assert %{label: [_ | _]} = errors_on(cs)
  end

  test "rename keeps the slug" do
    {:ok, t} = CustomThemes.import(@css)
    assert {:ok, renamed} = CustomThemes.rename(t, "Quay Night")
    assert renamed.label == "Quay Night" and renamed.slug == "harbor-dusk"
    assert [%{label: "Quay Night"}] = CustomThemes.list()
  end

  test "rename rejects an empty or 61-char label" do
    {:ok, t} = CustomThemes.import(@css)
    assert {:error, %Ecto.Changeset{}} = CustomThemes.rename(t, "")
    assert {:error, %Ecto.Changeset{}} = CustomThemes.rename(t, String.duplicate("a", 61))
  end

  test "delete removes it from list" do
    {:ok, t} = CustomThemes.import(@css)
    assert {:ok, _} = CustomThemes.delete(t)
    assert CustomThemes.list() == []
  end

  test "list reloads after the cache is reset without a write" do
    {:ok, _} = CustomThemes.import(@css)
    Repo.delete_all(CustomTheme)
    assert length(CustomThemes.list()) == 1
    CustomThemes.reset_cache()
    assert CustomThemes.list() == []
  end

  test "the cache listener erases the key on a broadcast" do
    {:ok, _} = CustomThemes.import(@css)
    Repo.delete_all(CustomTheme)
    assert length(CustomThemes.list()) == 1

    Phoenix.PubSub.broadcast(Mydia.PubSub, "custom_themes", {:custom_themes_changed})
    # synchronous round trip so the listener has processed the message
    _ = :sys.get_state(Mydia.Accounts.CustomThemes.CacheListener)
    assert CustomThemes.list() == []
  end

  test "selection_count counts both slots" do
    {:ok, t} = CustomThemes.import(@css)
    id = CustomTheme.theme_id(t)

    for prefs <- [
          %{"dark_theme" => id},
          %{"dark_theme" => id},
          %{"light_theme" => id},
          %{"dark_theme" => "dracula"}
        ] do
      Repo.insert!(%UserPreference{user_id: user_fixture().id, preferences: prefs})
    end

    assert CustomThemes.selection_count(t) == 3
  end

  test "export round-trips" do
    {:ok, t} = CustomThemes.import(@css)
    out = CustomThemes.export(t)
    assert out =~ ~s(@plugin "daisyui/theme" {)
    assert out =~ "color-scheme: dark;"
    assert {:ok, r} = Import.parse(out)
    assert {r.label, r.slug, r.variables} == {t.label, t.slug, t.variables}
  end
end
