defmodule Mydia.Accounts.Themes.Color do
  @moduledoc """
  Converts the CSS color notations daisyUI themes use into `#rrggbb`.

  Alpha is ignored. Out-of-gamut oklch/oklab values are clamped per channel.
  """

  @doc "Converts a color string to `{:ok, \"#rrggbb\"}`, or `:error` when it is not understood."
  @spec to_hex(String.t()) :: {:ok, String.t()} | :error
  def to_hex(value) when is_binary(value) do
    value |> String.trim() |> String.downcase() |> convert()
  rescue
    # number/1 bounds every input, so this is a backstop, never the plan.
    ArithmeticError -> :error
  end

  def to_hex(_), do: :error

  defp convert("#" <> hex) do
    if hex =~ ~r/^[0-9a-f]+$/ do
      case String.graphemes(hex) do
        [r, g, b] -> {:ok, "#" <> r <> r <> g <> g <> b <> b}
        [r, g, b, _a] -> {:ok, "#" <> r <> r <> g <> g <> b <> b}
        [_, _, _, _, _, _] -> {:ok, "#" <> hex}
        [_, _, _, _, _, _, _, _] -> {:ok, "#" <> binary_part(hex, 0, 6)}
        _ -> :error
      end
    else
      :error
    end
  end

  defp convert(value) do
    with [_, fun, args] <- Regex.run(~r/^([a-z]+)\(([^()]*)\)$/, value),
         tokens when tokens != [] <- String.split(args, ~r/[\s,\/]+/, trim: true) do
      convert_function(fun, tokens)
    else
      _ -> :error
    end
  end

  defp convert_function("oklch", [l, c, h | _]) do
    with {:ok, l} <- lightness(l),
         {:ok, c} <- chroma(c),
         {:ok, h} <- number(h, "deg") do
      rad = h * :math.pi() / 180
      oklab_to_hex(l, c * :math.cos(rad), c * :math.sin(rad))
    end
  end

  defp convert_function("oklab", [l, a, b | _]) do
    with {:ok, l} <- lightness(l),
         {:ok, a} <- number(a),
         {:ok, b} <- number(b) do
      oklab_to_hex(l, a, b)
    end
  end

  defp convert_function(fun, [r, g, b | _]) when fun in ["rgb", "rgba"] do
    with {:ok, r} <- rgb_channel(r),
         {:ok, g} <- rgb_channel(g),
         {:ok, b} <- rgb_channel(b) do
      {:ok, to_hex_string([r, g, b])}
    end
  end

  defp convert_function(fun, [h, s, l | _]) when fun in ["hsl", "hsla"] do
    with {:ok, h} <- number(h, "deg"),
         {:ok, s} <- percent(s),
         {:ok, l} <- percent(l) do
      {:ok, h |> hsl_to_rgb(s, l) |> to_hex_string()}
    end
  end

  defp convert_function(_, _), do: :error

  defp oklab_to_hex(l, a, b) do
    l_ = l + 0.3963377774 * a + 0.2158037573 * b
    m_ = l - 0.1055613458 * a - 0.0638541728 * b
    s_ = l - 0.0894841775 * a - 1.2914855480 * b

    lc = l_ * l_ * l_
    mc = m_ * m_ * m_
    sc = s_ * s_ * s_

    r = 4.0767416621 * lc - 3.3077115913 * mc + 0.2309699292 * sc
    g = -1.2684380046 * lc + 2.6097574011 * mc - 0.3413193965 * sc
    bl = -0.0041960863 * lc - 0.7034186147 * mc + 1.7076147010 * sc

    {:ok, [r, g, bl] |> Enum.map(&(&1 |> gamma() |> clamp01())) |> to_hex_string()}
  end

  defp gamma(x) when x <= 0.0031308, do: 12.92 * x
  defp gamma(x), do: 1.055 * :math.pow(x, 1 / 2.4) - 0.055

  defp clamp01(x), do: x |> max(0.0) |> min(1.0)

  # HSL to RGB, all outputs in 0..1.
  defp hsl_to_rgb(h, s, l) do
    h = h - 360 * Float.floor(h / 360)
    c = (1 - abs(2 * l - 1)) * s
    x = c * (1 - abs(fmod(h / 60, 2) - 1))
    m = l - c / 2

    {r, g, b} =
      cond do
        h < 60 -> {c, x, 0.0}
        h < 120 -> {x, c, 0.0}
        h < 180 -> {0.0, c, x}
        h < 240 -> {0.0, x, c}
        h < 300 -> {x, 0.0, c}
        true -> {c, 0.0, x}
      end

    [r + m, g + m, b + m]
  end

  defp fmod(x, y), do: x - y * Float.floor(x / y)

  # Channels are 0..1 floats.
  defp to_hex_string(channels) do
    "#" <>
      Enum.map_join(channels, fn c ->
        c
        |> clamp01()
        |> Kernel.*(255)
        |> round()
        |> Integer.to_string(16)
        |> String.downcase()
        |> String.pad_leading(2, "0")
      end)
  end

  defp lightness(token) do
    if String.ends_with?(token, "%") do
      percent(token)
    else
      number(token)
    end
  end

  defp chroma(token) do
    if String.ends_with?(token, "%") do
      with {:ok, p} <- percent(token), do: {:ok, p * 0.4}
    else
      number(token)
    end
  end

  defp rgb_channel(token) do
    if String.ends_with?(token, "%") do
      percent(token)
    else
      with {:ok, n} <- number(token), do: {:ok, n / 255}
    end
  end

  # "50%" -> 0.5
  defp percent(token) do
    with true <- String.ends_with?(token, "%"),
         {:ok, n} <- number(String.trim_trailing(token, "%")) do
      {:ok, n / 100}
    else
      _ -> :error
    end
  end

  # Plain decimals only: no exponent, and at most @max_number in magnitude, so
  # the arithmetic below can never overflow a float.
  @max_number 1_000_000.0

  defp number(token, unit \\ nil) do
    token = if unit, do: String.trim_trailing(token, unit), else: token
    token = token |> String.trim_leading("+") |> normalize_leading_dot()

    with true <- Regex.match?(~r/\A-?\d{1,7}(\.\d+)?\z/, token),
         {n, ""} when abs(n) <= @max_number <- Float.parse(token) do
      {:ok, n}
    else
      _ -> :error
    end
  end

  defp normalize_leading_dot("." <> _ = t), do: "0" <> t
  defp normalize_leading_dot("-." <> rest), do: "-0." <> rest
  defp normalize_leading_dot(t), do: t
end
