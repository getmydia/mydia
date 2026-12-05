defmodule Mydia.Accounts.Themes.ColorTest do
  use ExUnit.Case, async: true

  alias Mydia.Accounts.Themes.Color

  test "hex forms normalise to six lowercase digits" do
    assert Color.to_hex("#FFF") == {:ok, "#ffffff"}
    assert Color.to_hex("#11223344") == {:ok, "#112233"}
  end

  test "oklch white and black" do
    assert {Color.to_hex("oklch(100% 0 0)"), Color.to_hex("oklch(0% 0 0)")} ==
             {{:ok, "#ffffff"}, {:ok, "#000000"}}
  end

  test "oklch matches known values" do
    # sRGB red and blue primaries expressed in oklch, and Tailwind v4's blue-500.
    assert Color.to_hex("oklch(62.8% 0.2577 29.23)") == {:ok, "#ff0000"}
    assert Color.to_hex("oklch(45.2% 0.313 264.05)") == {:ok, "#0000ff"}
    assert Color.to_hex("oklch(62.3% 0.214 259.815)") == {:ok, "#2b7fff"}
  end

  test "oklch out of gamut clamps" do
    assert {:ok, "#" <> _} = Color.to_hex("oklch(100% 0.4 30)")
  end

  test "oklch with decimal lightness and alpha" do
    assert {:ok, _} = Color.to_hex("oklch(0.5 0.1 240 / 0.5)")
    assert {:ok, _} = Color.to_hex("oklch(0.5 0.1 240deg)")
  end

  test "rgb, hsl and oklab" do
    assert Color.to_hex("rgb(59 130 246)") == {:ok, "#3b82f6"}
    assert Color.to_hex("rgb(59, 130, 246)") == {:ok, "#3b82f6"}
    assert Color.to_hex("hsl(0 100% 50%)") == {:ok, "#ff0000"}
    assert {:ok, _} = Color.to_hex("oklab(0.628 -0.03 -0.2)")
    assert {:ok, _} = Color.to_hex("oklab(0.628 -.03 .2)")
  end

  test "exponent notation and huge numbers are refused, not raised" do
    for value <- [
          "oklch(1e200 0 0)",
          "oklch(50% 1e200 0)",
          "oklch(0.5 0.1 1e308deg)",
          "oklch(1E2 0 0)",
          "rgb(1e2 0 0)",
          "hsl(1e308 50% 50%)",
          "oklch(#{String.duplicate("9", 120)} 0 0)",
          "oklab(0.5 #{String.duplicate("9", 120)} 0)"
        ] do
      assert Color.to_hex(value) == :error, "expected :error for #{value}"
    end
  end

  test "extra components and stray separators are refused" do
    for value <- [
          "rgb(255 0 0 0 0)",
          "rgb(255 0 0 0)",
          "rgb(255 0)",
          "rgb(255, 0, 0, 0.5, 1)",
          "rgb(255 0 0 / 0.5 / 1)",
          "rgb(255 0 0 / 0.5 1)",
          "rgb(255, 0 0)",
          "rgb(255, 0, 0 / 0.5)",
          "rgb(255 0 0 /)",
          "oklch(0.5 0.1 240 0.5)",
          "oklch(0.5, 0.1, 240)",
          "hsl(0 100% 50% 1)"
        ] do
      assert Color.to_hex(value) == :error, "expected :error for #{value}"
    end
  end

  test "alpha forms stay accepted" do
    assert Color.to_hex("rgb(255 0 0 / 0.5)") == {:ok, "#ff0000"}
    assert Color.to_hex("rgb(255 0 0 / 50%)") == {:ok, "#ff0000"}
    assert Color.to_hex("rgba(255, 0, 0, 0.5)") == {:ok, "#ff0000"}
    assert Color.to_hex("hsla(0, 100%, 50%, 0.5)") == {:ok, "#ff0000"}
    assert Color.to_hex("oklch(0.5 0.1 240/0.5)") == Color.to_hex("oklch(0.5 0.1 240)")
  end

  test "oklab accepts percentage a and b" do
    assert Color.to_hex("oklab(50% 0% 0%)") == Color.to_hex("oklab(0.5 0 0)")
    assert Color.to_hex("oklab(62.8% 25% -50%)") == Color.to_hex("oklab(0.628 0.1 -0.2)")
  end

  test "modern hsl accepts numeric saturation and lightness, legacy hsl does not" do
    assert Color.to_hex("hsl(0 100 50)") == {:ok, "#ff0000"}
    assert Color.to_hex("hsl(120 100% 25)") == {:ok, "#008000"}
    assert Color.to_hex("hsl(0, 100, 50)") == :error
  end

  test "negative hsl saturation clamps to gray" do
    assert Color.to_hex("hsl(0 -100% 50%)") == {:ok, "#808080"}
  end

  test "garbage" do
    assert Color.to_hex("blue") == :error
    assert Color.to_hex("oklch(a b c)") == :error
  end
end
