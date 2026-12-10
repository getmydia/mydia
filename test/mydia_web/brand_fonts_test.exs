defmodule MydiaWeb.BrandFontsTest do
  @moduledoc """
  The brand typefaces (design/brand/README.md, "Typefaces"): Inter for text,
  Outfit for headings, self-hosted from priv/static/fonts and never from a
  font CDN. If a font fails to load, the text must still render in the
  system font.
  """
  use ExUnit.Case, async: true

  @css_path Path.expand("../../assets/css/app.css", __DIR__)
  @fonts_dir Path.expand("../../priv/static/fonts", __DIR__)

  @font_files ~w(
    inter-latin-wght-normal.woff2
    inter-latin-ext-wght-normal.woff2
    inter-cyrillic-wght-normal.woff2
    outfit-latin-wght-normal.woff2
    outfit-latin-ext-wght-normal.woff2
  )

  setup_all do
    %{css: File.read!(@css_path)}
  end

  test "every font file is vendored with its licence" do
    for file <- @font_files ++ ~w(OFL-Inter.txt OFL-Outfit.txt) do
      assert File.exists?(Path.join(@fonts_dir, file)), "missing priv/static/fonts/#{file}"
    end
  end

  test "each font file is served from the app's own /fonts path", %{css: css} do
    for file <- @font_files do
      assert css =~ ~s|url("/fonts/#{file}")|, "app.css does not load /fonts/#{file}"
    end

    refute css =~ "fonts.googleapis.com"
    refute css =~ "fonts.gstatic.com"
  end

  test "every @font-face swaps in the font without blocking text", %{css: css} do
    faces = Regex.scan(~r/@font-face\s*\{[^}]*\}/, css) |> List.flatten()

    assert length(faces) == length(@font_files)
    assert Enum.all?(faces, &(&1 =~ "font-display: swap"))
  end

  test "Inter is the sans family and Outfit the display family, with system fallbacks",
       %{css: css} do
    assert css =~ ~r/--font-sans:\s*"Inter",\s*ui-sans-serif/
    assert css =~ ~r/--font-display:\s*"Outfit",\s*"Inter",\s*ui-sans-serif/
  end
end
