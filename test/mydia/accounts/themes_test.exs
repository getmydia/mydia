defmodule Mydia.Accounts.ThemesTest do
  use Mydia.DataCase, async: false

  alias Mydia.Accounts.CustomThemes
  alias Mydia.Accounts.Themes
  alias Mydia.Accounts.Themes.{Selection, Theme}

  @dark_css """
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

  @light_css String.replace(@dark_css, "color-scheme: dark;", "color-scheme: light;")

  setup do
    CustomThemes.reset_cache()
    on_exit(&CustomThemes.reset_cache/0)
    :ok
  end

  test "custom themes join their scheme's list" do
    {:ok, _} = CustomThemes.import(@dark_css)
    assert %Theme{custom: true, scheme: :dark} = Themes.get("custom-harbor-dusk")
    assert List.last(Themes.dark()).id == "custom-harbor-dusk"
    refute Enum.any?(Themes.light(), & &1.custom)
    refute Enum.any?(Themes.builtin(), & &1.custom)
  end

  test "a selected custom theme resolves, and falls back once deleted" do
    {:ok, t} = CustomThemes.import(@dark_css)

    assert Themes.selection("dark", nil, "custom-harbor-dusk", nil).dark.id ==
             "custom-harbor-dusk"

    CustomThemes.delete(t)
    assert Themes.selection("dark", nil, "custom-harbor-dusk", nil).dark.id == "mydia-dark"
  end

  test "a theme replaced with the other scheme falls back in its old slot" do
    {:ok, _} = CustomThemes.import(@dark_css)
    {:ok, _} = CustomThemes.import(@light_css, replace: true)
    assert Themes.selection("dark", nil, "custom-harbor-dusk", nil).dark.id == "mydia-dark"

    assert Themes.selection("light", "custom-harbor-dusk", nil, nil).light.id ==
             "custom-harbor-dusk"
  end

  test "ids are unique and every theme is light or dark" do
    ids = Enum.map(Themes.all(), & &1.id)
    assert ids == Enum.uniq(ids)
    assert Enum.all?(Themes.all(), &(&1.scheme in [:light, :dark]))
    assert Enum.all?(Themes.all(), &(&1.base =~ ~r/^#[0-9a-f]{6}$/))
  end

  test "light/0 and dark/0 partition the catalogue" do
    assert Enum.all?(Themes.light(), &(&1.scheme == :light))
    assert Enum.all?(Themes.dark(), &(&1.scheme == :dark))
    assert length(Themes.light()) + length(Themes.dark()) == length(Themes.all())
  end

  test "defaults are the Mydia pair" do
    assert %Theme{id: "mydia-light", scheme: :light} = Themes.default(:light)
    assert %Theme{id: "mydia-dark", scheme: :dark} = Themes.default(:dark)

    assert %Selection{mode: "system", light: %{id: "mydia-light"}, dark: %{id: "mydia-dark"}} =
             Themes.default_selection()
  end

  test "get/2 only returns a theme of the asked scheme" do
    assert %Theme{id: "dracula"} = Themes.get("dracula", :dark)
    assert Themes.get("dracula", :light) == nil
    assert Themes.get("nope", :dark) == nil
    assert Themes.get(nil) == nil
    refute Themes.valid_id?("dracula", :light)
    assert Themes.valid_id?("nord", :light)
  end

  test "radii/0 lists the theme's own corners first, then the presets" do
    assert Themes.radii() == ~w(theme sharp soft round)
  end

  test "selection/4 falls back per field" do
    s = Themes.selection("dark", "nord", "dracula", "sharp")

    assert %Selection{mode: "dark", light: %{id: "nord"}, dark: %{id: "dracula"}, radius: "sharp"} =
             s

    s = Themes.selection("bogus", "dracula", "retired-theme", "pointy")
    assert s.mode == "system"
    assert s.light.id == "mydia-light"
    assert s.dark.id == "mydia-dark"
    assert s.radius == "theme"

    assert Themes.selection(nil, nil, nil, nil) == Themes.default_selection()
  end

  test "selection/4 keeps every listed radius and drops the rest on its own" do
    for radius <- Themes.radii() do
      assert Themes.selection("dark", "nord", "dim", radius).radius == radius
    end

    for bad <- [nil, "square", "", 3, :sharp] do
      s = Themes.selection("dark", "nord", "dim", bad)
      assert s.radius == "theme"
      assert s.mode == "dark"
      assert s.light.id == "nord"
      assert s.dark.id == "dim"
    end
  end

  test "active/1 picks the slot for fixed modes and nil for system" do
    assert Themes.active(Themes.selection("light", "nord", "dim", nil)).id == "nord"
    assert Themes.active(Themes.selection("dark", "nord", "dim", nil)).id == "dim"
    assert Themes.active(Themes.selection("system", "nord", "dim", nil)) == nil
  end

  test "the zinc pair is listed last in each scheme" do
    assert %Theme{id: "zinc-light", label: "Zinc Light", base: "#ffffff"} =
             List.last(Themes.light())

    assert %Theme{id: "zinc-dark", label: "Zinc Dark", base: "#09090b"} =
             List.last(Themes.dark())
  end

  test "to_client/1 is the push_event payload" do
    assert Themes.to_client(Themes.selection("dark", "nord", "dim", "soft")) == %{
             mode: "dark",
             radius: "soft",
             light_theme: "nord",
             dark_theme: "dim",
             light_base: Themes.get("nord").base,
             dark_base: Themes.get("dim").base
           }
  end
end
