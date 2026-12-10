defmodule Mydia.Accounts.Themes.Import do
  @moduledoc """
  Parses a daisyUI custom theme block into validated variables.

  Accepts the generator's `@plugin "daisyui/theme" { ... }` block, the CDN
  selector form, or a bare `key: value;` body. Every value is checked against a
  strict allowlist, so nothing outside that grammar can reach the page.
  """

  alias Mydia.Accounts.Themes.Color
  alias Mydia.Accounts.Themes.Import.Result

  @max_bytes 64 * 1024
  @max_slug 40

  @color_names ~w(base-100 base-200 base-300 base-content)
               |> Kernel.++(
                 for n <- ~w(primary secondary accent neutral info success warning error),
                     suffix <- ["", "-content"],
                     do: n <> suffix
               )

  @other_names ~w(radius-selector radius-field radius-box size-selector size-field border depth noise)

  # With no `:root` fallback in our daisyUI build, a missing color is unset on
  # the page, so all 20 are required.
  @required Enum.map(@color_names, &("--color-" <> &1))

  # daisyUI's own defaults, filled in when a theme leaves one out.
  @defaults %{
    "--radius-selector" => "0.5rem",
    "--radius-field" => "0.25rem",
    "--radius-box" => "0.5rem",
    "--size-selector" => "0.25rem",
    "--size-field" => "0.25rem",
    "--border" => "1px",
    "--depth" => "1",
    "--noise" => "0"
  }

  @variables @required ++ Enum.map(@other_names, &("--" <> &1))
  @variables_set MapSet.new(@variables)

  @ignored_flags ~w(default prefersdark themecontroller)

  @color_fn ~r/\A(oklch|oklab|rgba?|hsla?)\(\s*[0-9.%deg ,\/+-]+\)\z/i
  @color_hex ~r/\A#([0-9a-f]{3}|[0-9a-f]{4}|[0-9a-f]{6}|[0-9a-f]{8})\z/i
  @length ~r/\A(0|\d*\.?\d+(rem|px))\z/i
  @border ~r/\A\d*\.?\d+(px|rem)\z/i
  @flag ~r/\A[01]\z/

  @doc "The 28 theme variable names, in canonical order."
  @spec variables() :: [String.t()]
  def variables, do: @variables

  @doc "Parses a theme block. Returns every problem found on failure."
  @spec parse(binary()) :: {:ok, Result.t()} | {:error, [String.t()]}
  def parse(css) when is_binary(css) and byte_size(css) > @max_bytes do
    {:error, ["The theme is larger than #{div(@max_bytes, 1024)} KB."]}
  end

  def parse(css) when is_binary(css) do
    stripped = Regex.replace(~r/\/\*.*?\*\//s, css, "")

    with {:ok, selector_name, body} <- extract_body(stripped),
         {:ok, pairs} <- split_pairs(body) do
      build(pairs, selector_name)
    else
      {:error, errors} -> {:error, errors}
    end
  end

  @doc "Whether `value` is allowed for the known variable `name`."
  @spec valid_value?(String.t(), String.t()) :: boolean()
  def valid_value?("--color-" <> _ = name, value) when is_binary(value) do
    MapSet.member?(@variables_set, name) and color?(value)
  end

  def valid_value?("--radius-" <> _ = name, value), do: known_match?(name, value, @length)
  def valid_value?("--size-" <> _ = name, value), do: known_match?(name, value, @length)
  def valid_value?("--border", value), do: known_match?("--border", value, @border)
  def valid_value?("--depth", value), do: known_match?("--depth", value, @flag)
  def valid_value?("--noise", value), do: known_match?("--noise", value, @flag)
  def valid_value?(_, _), do: false

  defp known_match?(name, value, regex) when is_binary(value) do
    MapSet.member?(@variables_set, name) and Regex.match?(regex, value)
  end

  defp known_match?(_, _, _), do: false

  defp color?(value) do
    (Regex.match?(@color_fn, value) or Regex.match?(@color_hex, value)) and
      match?({:ok, _}, Color.to_hex(value))
  end

  # Returns the name carried by the selector (or nil) and the declaration body.
  defp extract_body(css) do
    case :binary.match(css, "{") do
      :nomatch ->
        {:ok, nil, css}

      {open, _} ->
        selector = binary_part(css, 0, open)
        rest = binary_part(css, open + 1, byte_size(css) - open - 1)

        case last_close(rest) do
          nil -> {:error, ["The theme block has an opening brace but no closing brace."]}
          close -> {:ok, selector_name(selector), binary_part(rest, 0, close)}
        end
    end
  end

  defp last_close(rest) do
    case :binary.matches(rest, "}") do
      [] -> nil
      matches -> matches |> List.last() |> elem(0)
    end
  end

  defp selector_name(selector) do
    case Regex.run(~r/\[data-theme=["']?([^"'\]]+)["']?\]/, selector) ||
           Regex.run(~r/value=["']?([^"'\]\s)]+)["']?/, selector) do
      [_, name] -> name
      _ -> nil
    end
  end

  defp split_pairs(body) do
    {pairs, errors} =
      body
      |> String.split(";")
      |> Enum.map(&String.trim/1)
      |> Enum.reject(&(&1 == ""))
      |> Enum.reduce({[], []}, fn part, {pairs, errors} ->
        case parse_pair(part) do
          {:ok, pair} -> {[pair | pairs], errors}
          {:error, message} -> {pairs, [message | errors]}
        end
      end)

    case errors do
      [] -> {:ok, Enum.reverse(pairs)}
      _ -> {:error, Enum.reverse(errors)}
    end
  end

  defp parse_pair(part) do
    with [key, value] <- String.split(part, ":", parts: 2),
         key = key |> String.trim() |> String.downcase(),
         true <- Regex.match?(~r/^[a-z0-9-]+$/, key) do
      {:ok, {key, String.trim(value)}}
    else
      _ -> {:error, "Not a `key: value` declaration: #{inspect(truncate(part))}."}
    end
  end

  defp truncate(text) when byte_size(text) > 60, do: String.slice(text, 0, 60) <> "..."
  defp truncate(text), do: text

  defp build(pairs, selector_name) do
    state =
      Enum.reduce(pairs, %{name: nil, scheme: nil, variables: %{}, ignored: [], errors: []}, fn
        {"name", value}, acc ->
          %{acc | name: unquote_value(value)}

        # daisyUI's theme generator exports `color-scheme: "light";`, quoted,
        # while the CSS property itself takes the bare keyword. Take both.
        {"color-scheme", value}, acc ->
          case value |> unquote_value() |> String.downcase() do
            scheme when scheme in ["light", "dark"] ->
              %{acc | scheme: String.to_existing_atom(scheme)}

            _ ->
              add_error(acc, "color-scheme must be `light` or `dark`, got #{inspect(value)}.")
          end

        {flag, _value}, acc when flag in @ignored_flags ->
          acc

        {key, value}, acc ->
          if MapSet.member?(@variables_set, key) do
            if valid_value?(key, value) do
              %{acc | variables: Map.put(acc.variables, key, value)}
            else
              add_error(acc, "#{key} has an unsupported value: #{inspect(truncate(value))}.")
            end
          else
            %{acc | ignored: [key | acc.ignored]}
          end
      end)

    label = selector_name || state.name
    slug = slugify(label)

    errors =
      state.errors
      |> Enum.reverse()
      |> Kernel.++(name_errors(label, slug))
      |> Kernel.++(missing_errors(state.variables, state.errors))

    case errors do
      [] ->
        {:ok, base} = Color.to_hex(state.variables["--color-base-100"])

        {:ok,
         %Result{
           label: label,
           slug: slug,
           scheme: state.scheme || :light,
           variables: Map.merge(@defaults, state.variables),
           base: base,
           ignored: Enum.reverse(state.ignored)
         }}

      _ ->
        {:error, errors}
    end
  end

  defp add_error(acc, message), do: %{acc | errors: [message | acc.errors]}

  defp unquote_value(value) do
    value |> String.trim() |> String.trim("\"") |> String.trim("'") |> String.trim()
  end

  defp name_errors(nil, _), do: ["The theme needs a `name`."]
  defp name_errors(_label, ""), do: ["The theme `name` needs at least one letter or digit."]
  defp name_errors(_, _), do: []

  # A required variable that was present but invalid already has its own error.
  defp missing_errors(variables, existing_errors) do
    missing =
      for name <- @required,
          not Map.has_key?(variables, name),
          not Enum.any?(existing_errors, &String.starts_with?(&1, name <> " ")) do
        name
      end

    case missing do
      [] -> []
      names -> ["Missing required colors: #{Enum.join(names, ", ")}."]
    end
  end

  defp slugify(nil), do: ""

  defp slugify(label) do
    label
    |> String.downcase()
    |> String.replace(~r/[^a-z0-9]+/, "-")
    |> String.trim("-")
    |> String.slice(0, @max_slug)
    |> String.trim("-")
  end
end
