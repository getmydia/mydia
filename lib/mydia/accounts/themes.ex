defmodule Mydia.Accounts.Themes do
  @moduledoc """
  The UI themes a user can pick, and how a stored choice resolves.

  This list is the source of truth for the picker and for preference
  validation. Every id here needs a matching `[data-theme="<id>"]` rule in
  the CSS (`assets/css/mydiaTheme.ts`, the daisyUI `themes:` list and the
  Catppuccin plugins in `assets/css/app.css`);
  `MydiaWeb.ThemesCssParityTest` fails when the two drift apart. That holds
  for `builtin/0` only: custom themes come from `Mydia.Accounts.CustomThemes`
  (ids `custom-<slug>`), are listed after the built-ins, and carry their own
  generated CSS.

  Removing a theme is safe: a stored id that is no longer listed reads as
  the default for its slot.

  Corner roundness is a separate choice. `theme` keeps the theme's own radii;
  every other id in `radii/0` needs a `:root[data-radius="<id>"]` rule in
  `assets/css/app.css`, also checked by the parity test.
  """
  alias Mydia.Accounts.{CustomTheme, CustomThemes}
  alias Mydia.Accounts.Themes.{Selection, Theme}

  @modes ~w(system light dark)
  @radii ~w(theme sharp soft round)

  @doc "The themes shipped in the stylesheet, light first, in picker order."
  @spec builtin() :: [Theme.t()]
  def builtin do
    [
      %Theme{id: "mydia-light", label: "Mydia Light", scheme: :light, base: "#f8fafc"},
      %Theme{id: "nord", label: "Nord", scheme: :light, base: "#eceff4"},
      %Theme{id: "emerald", label: "Emerald", scheme: :light, base: "#ffffff"},
      %Theme{id: "zinc-light", label: "Zinc Light", scheme: :light, base: "#ffffff"},
      %Theme{id: "mydia-dark", label: "Mydia Dark", scheme: :dark, base: "#0f172a"},
      %Theme{id: "mydia-oled", label: "Mydia OLED", scheme: :dark, base: "#000000"},
      %Theme{id: "dim", label: "Dim", scheme: :dark, base: "#2a303c"},
      %Theme{id: "dracula", label: "Dracula", scheme: :dark, base: "#282a36"},
      %Theme{id: "night", label: "Night", scheme: :dark, base: "#0f172a"},
      %Theme{id: "sunset", label: "Sunset", scheme: :dark, base: "#121c22"},
      %Theme{id: "frappe", label: "Catppuccin Frappé", scheme: :dark, base: "#303446"},
      %Theme{id: "macchiato", label: "Catppuccin Macchiato", scheme: :dark, base: "#24273a"},
      %Theme{id: "mocha", label: "Catppuccin Mocha", scheme: :dark, base: "#1e1e2e"},
      %Theme{id: "zinc-dark", label: "Zinc Dark", scheme: :dark, base: "#09090b"}
    ]
  end

  @doc "The three modes: follow the OS, always light, always dark."
  def modes, do: @modes

  @doc "Corner roundness choices: the theme's own, or one of three presets."
  def radii, do: @radii

  @doc "Every theme in picker order: the built-ins, then the imported ones."
  @spec all() :: [Theme.t()]
  def all, do: builtin() ++ Enum.map(CustomThemes.list(), &from_custom/1)

  def light, do: Enum.filter(all(), &(&1.scheme == :light))
  def dark, do: Enum.filter(all(), &(&1.scheme == :dark))

  @doc "The theme with this id, or nil."
  def get(id) when is_binary(id), do: Enum.find(all(), &(&1.id == id))
  def get(_id), do: nil

  @doc "The theme with this id if it belongs to `scheme`, else nil."
  def get(id, scheme) do
    case get(id) do
      %Theme{scheme: ^scheme} = theme -> theme
      _ -> nil
    end
  end

  def valid_id?(id, scheme), do: get(id, scheme) != nil

  # Built-ins only: a default must resolve even when custom themes cannot load.
  def default(:light), do: Enum.find(builtin(), &(&1.id == "mydia-light"))
  def default(:dark), do: Enum.find(builtin(), &(&1.id == "mydia-dark"))

  def default_selection, do: selection(nil, nil, nil, nil)

  @doc """
  Resolves stored values into a `Selection`. Each field falls back on its
  own, so one bad value never discards the others.
  """
  def selection(mode, light_id, dark_id, radius) do
    %Selection{
      mode: if(mode in @modes, do: mode, else: "system"),
      light: get(light_id, :light) || default(:light),
      dark: get(dark_id, :dark) || default(:dark),
      radius: if(radius in @radii, do: radius, else: "theme")
    }
  end

  @doc "The theme on screen for a fixed mode; nil in system mode, where only the browser knows."
  def active(%Selection{mode: "light", light: theme}), do: theme
  def active(%Selection{mode: "dark", dark: theme}), do: theme
  def active(%Selection{}), do: nil

  @doc "The `theme_changed` push_event payload read by `assets/js/theme.mjs`."
  def to_client(%Selection{} = s) do
    %{
      mode: s.mode,
      radius: s.radius,
      light_theme: s.light.id,
      dark_theme: s.dark.id,
      light_base: s.light.base,
      dark_base: s.dark.base
    }
  end

  defp from_custom(%CustomTheme{scheme: scheme, base: base, label: label} = theme) do
    %Theme{
      id: CustomTheme.theme_id(theme),
      label: label,
      scheme: scheme_atom(scheme),
      base: base,
      custom: true
    }
  end

  defp scheme_atom("light"), do: :light
  defp scheme_atom("dark"), do: :dark
end
