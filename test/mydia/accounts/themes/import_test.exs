defmodule Mydia.Accounts.Themes.ImportTest do
  use ExUnit.Case, async: true

  alias Mydia.Accounts.Themes.Import
  alias Mydia.ThemeFixtures

  @generator_block """
  @plugin "daisyui/theme" {
    name: "Harbor Dusk";
    default: false;
    prefersdark: false;
    color-scheme: "light";
    --color-base-100: oklch(98% 0.02 240);
    --color-base-200: oklch(95% 0.03 240);
    --color-base-300: oklch(92% 0.04 240);
    --color-base-content: oklch(20% 0.05 240);
    --color-primary: oklch(55% 0.3 240);
    --color-primary-content: oklch(98% 0.01 240);
    --color-secondary: oklch(70% 0.25 200);
    --color-secondary-content: oklch(98% 0.01 200);
    --color-accent: oklch(65% 0.25 160);
    --color-accent-content: oklch(98% 0.01 160);
    --color-neutral: oklch(40% 0.1 240);
    --color-neutral-content: oklch(98% 0.01 240);
    --color-info: oklch(70% 0.2 220);
    --color-info-content: oklch(98% 0.01 220);
    --color-success: oklch(65% 0.25 140);
    --color-success-content: oklch(98% 0.01 140);
    --color-warning: oklch(80% 0.25 80);
    --color-warning-content: oklch(20% 0.05 80);
    --color-error: oklch(65% 0.3 30);
    --color-error-content: oklch(98% 0.01 30);
    --radius-selector: 1rem;
    --radius-field: 0.25rem;
    --radius-box: 0.5rem;
    --size-selector: 0.25rem;
    --size-field: 0.25rem;
    --border: 1px;
    --depth: 1;
    --noise: 0;
  }
  """

  # Every color but base-100, so a test can supply its own base-100 value.
  @colors_but_base ThemeFixtures.color_declarations()
                   |> String.split("\n")
                   |> Enum.reject(&String.starts_with?(&1, "--color-base-100:"))
                   |> Enum.join(" ")

  @colors "--color-base-100: #fff; " <> @colors_but_base

  @base ~s(name: "A"; ) <> @colors <> " "

  test "variables/0 lists the 28 names in canonical order" do
    vars = Import.variables()
    assert length(vars) == 28

    assert Enum.take(vars, 6) ==
             ~w(--color-base-100 --color-base-200 --color-base-300 --color-base-content --color-primary --color-primary-content)

    assert Enum.take(vars, -8) ==
             ~w(--radius-selector --radius-field --radius-box --size-selector --size-field --border --depth --noise)
  end

  test "parses the generator block" do
    assert {:ok, r} = Import.parse(@generator_block)
    assert r.label == "Harbor Dusk"
    assert r.slug == "harbor-dusk"
    assert r.scheme == :light
    assert map_size(r.variables) == 28
    assert r.variables["--color-base-100"] == "oklch(98% 0.02 240)"
    assert r.base =~ ~r/^#[0-9a-f]{6}$/
    assert r.ignored == []
  end

  test "accepts a bare body and the CDN selector form" do
    assert {:ok, %{slug: "harbor-dusk"}} =
             Import.parse(~s(name: "Harbor Dusk"; ) <> @colors)

    assert {:ok, %{slug: "night-pier", scheme: :dark, label: "night-pier"}} =
             Import.parse(
               ~s|:root:has(input.theme-controller[value=night-pier]:checked),[data-theme="night-pier"] { color-scheme: dark; | <>
                 @colors <> " }"
             )
  end

  test "strips comments and ignores daisyUI flags" do
    assert {:ok, r} =
             Import.parse(
               ~s(/* x */ name: "A"; default: true; prefersdark: false; themecontroller: true; /* y */ ) <>
                 @colors
             )

    assert r.ignored == []
  end

  test "defaults color-scheme to light" do
    assert {:ok, %{scheme: :light}} = Import.parse(@base)
  end

  test "accepts color-scheme quoted, as daisyUI's theme generator exports it, or bare" do
    assert {:ok, %{scheme: :dark}} = Import.parse(@base <> ~s(color-scheme: "dark";))
    assert {:ok, %{scheme: :dark}} = Import.parse(@base <> "color-scheme: 'dark';")
    assert {:ok, %{scheme: :dark}} = Import.parse(@base <> "color-scheme: dark;")
  end

  test "rejects an invalid color-scheme" do
    assert {:error, [msg]} = Import.parse(@base <> "color-scheme: sepia;")
    assert msg =~ "color-scheme"
  end

  test "drops unknown properties into ignored" do
    assert {:ok, r} = Import.parse(@base <> "--color-custom: #fff; font-family: x;")
    assert r.ignored == ["--color-custom", "font-family"]
  end

  test "requires every color and lists each missing one" do
    assert {:error, [msg]} =
             Import.parse(
               ~s(name: "A"; --color-base-100: #fff; --color-base-content: #000; --color-primary: #fff;)
             )

    missing =
      Import.variables()
      |> Enum.filter(&String.starts_with?(&1, "--color-"))
      |> Kernel.--(~w(--color-base-100 --color-base-content --color-primary))

    assert length(missing) == 17
    for name <- missing, do: assert(msg =~ name)
    refute msg =~ "--color-primary,"
    refute msg =~ "--color-base-100"
  end

  test "a missing color with an invalid sibling still reports both" do
    assert {:error, errors} =
             Import.parse(~s(name: "A"; --color-base-100: red; ) <> @colors_but_base)

    assert [invalid] = errors
    assert invalid =~ "--color-base-100 has an unsupported value"
  end

  test "absent non-color variables take daisyUI's defaults" do
    assert {:ok, r} = Import.parse(@base)
    assert map_size(r.variables) == 28

    assert Map.take(r.variables, Enum.take(Import.variables(), -8)) == %{
             "--radius-selector" => "0.5rem",
             "--radius-field" => "0.25rem",
             "--radius-box" => "0.5rem",
             "--size-selector" => "0.25rem",
             "--size-field" => "0.25rem",
             "--border" => "1px",
             "--depth" => "1",
             "--noise" => "0"
           }

    assert {:ok, r} = Import.parse(@base <> "--radius-box: 1rem; --noise: 1;")
    assert r.variables["--radius-box"] == "1rem"
    assert r.variables["--noise"] == "1"
  end

  test "a color in exponent notation is an error naming the variable" do
    assert {:error, [msg]} =
             Import.parse(~s|name: "A"; --color-base-100: oklch(1e200 0 0); | <> @colors_but_base)

    assert msg =~ "--color-base-100"
  end

  test "requires a name" do
    assert {:error, [msg]} = Import.parse(@colors)
    assert msg =~ "name"
  end

  test "rejects input over 64 KB" do
    big = @base <> String.duplicate("a", 65 * 1024)
    assert {:error, [msg]} = Import.parse(big)
    assert msg =~ "64 KB"
  end

  test "rejects a name with no letters or digits" do
    assert {:error, [msg]} =
             Import.parse(~s(name: "!!!"; ) <> @colors)

    assert msg =~ "name"
  end

  test "truncates long slugs" do
    name = String.duplicate("ab ", 30)

    assert {:ok, %{slug: slug}} =
             Import.parse(~s(name: "#{name}"; ) <> @colors)

    assert String.length(slug) <= 40
    refute String.ends_with?(slug, "-")
  end

  test "garbage that is not a key: value pair is an error" do
    assert {:error, [msg]} = Import.parse(@base <> "nonsense;")
    assert msg =~ "nonsense"
  end

  for bad <- [
        "red; } body { display:none",
        "url(https://x.test/a.png)",
        "expression(alert(1))",
        "</style><script>alert(1)</script>",
        "oklch(50% 0.1 240) !important",
        "var(--x)",
        "@import url(x)"
      ] do
    test "rejects #{inspect(bad)}" do
      assert {:error, [_ | _]} =
               Import.parse(
                 ~s(name: "A"; --color-base-100: #{unquote(bad)}; ) <> @colors_but_base
               )
    end
  end

  test "validates non-color variables" do
    assert {:error, [msg]} = Import.parse(@base <> "--depth: 2;")
    assert msg =~ "--depth"
    assert {:error, _} = Import.parse(@base <> "--radius-box: -1rem;")
    assert {:error, _} = Import.parse(@base <> "--border: 0;")

    assert {:ok, _} =
             Import.parse(
               @base <> "--radius-box: 0; --border: 1.5px; --size-field: 0.28125rem; --noise: 1;"
             )
  end

  test "valid_value?/2" do
    assert Import.valid_value?("--color-primary", "#abc")
    refute Import.valid_value?("--color-primary", "red")
    refute Import.valid_value?("--color-primary", "rgb(255 0 0 0 0)")
    assert Import.valid_value?("--color-primary", "oklab(50% 10% -10%)")
    assert Import.valid_value?("--color-primary", "hsl(0 100 50)")
    refute Import.valid_value?("--color-nope", "#abc")
    assert Import.valid_value?("--depth", "1")
    refute Import.valid_value?("--unknown", "1")
    refute Import.valid_value?("--depth", "1\n")
    refute Import.valid_value?("--color-primary", "#abc\n")
    refute Import.valid_value?("--border", "1px\n")
    refute Import.valid_value?("--radius-box", "1rem\n")
  end
end
