defmodule Mydia.ThemeFixtures do
  @moduledoc """
  daisyUI theme CSS for custom theme tests.

  The import parser requires all 20 `--color-*` variables, so every fixture
  here carries the full set.
  """

  @colors [
    {"--color-base-100", "oklch(25% 0.02 240)"},
    {"--color-base-200", "oklch(22% 0.03 240)"},
    {"--color-base-300", "oklch(19% 0.04 240)"},
    {"--color-base-content", "oklch(90% 0.05 240)"},
    {"--color-primary", "oklch(65% 0.2 240)"},
    {"--color-primary-content", "oklch(98% 0.01 240)"},
    {"--color-secondary", "oklch(70% 0.15 300)"},
    {"--color-secondary-content", "oklch(98% 0.01 300)"},
    {"--color-accent", "oklch(75% 0.18 160)"},
    {"--color-accent-content", "oklch(20% 0.05 160)"},
    {"--color-neutral", "oklch(40% 0.1 240)"},
    {"--color-neutral-content", "oklch(98% 0.01 240)"},
    {"--color-info", "oklch(70% 0.2 220)"},
    {"--color-info-content", "oklch(98% 0.01 220)"},
    {"--color-success", "oklch(65% 0.25 140)"},
    {"--color-success-content", "oklch(98% 0.01 140)"},
    {"--color-warning", "oklch(80% 0.25 80)"},
    {"--color-warning-content", "oklch(20% 0.05 80)"},
    {"--color-error", "oklch(65% 0.3 30)"},
    {"--color-error-content", "oklch(98% 0.01 30)"}
  ]

  @doc "The 20 color declarations, one per line, as a bare body."
  def color_declarations do
    Enum.map_join(@colors, "\n", fn {name, value} -> "#{name}: #{value};" end)
  end

  @doc """
  A complete generator block.

  Options: `:name` (default "Harbor Dusk"), `:scheme` (default "dark") and
  `:extra`, raw declarations appended inside the block.
  """
  def theme_css(opts \\ []) do
    name = Keyword.get(opts, :name, "Harbor Dusk")
    scheme = Keyword.get(opts, :scheme, "dark")
    extra = Keyword.get(opts, :extra, "")

    """
    @plugin "daisyui/theme" {
      name: "#{name}";
      default: false;
      prefersdark: false;
      color-scheme: #{scheme};
    #{color_declarations()}
      --radius-selector: 1rem;
      --radius-field: 0.25rem;
      --border: 1px;
      --depth: 1;
      --noise: 0;
    #{extra}
    }
    """
  end
end
