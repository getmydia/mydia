defmodule Mydia.Accounts.Themes.Theme do
  @moduledoc """
  One entry in `Mydia.Accounts.Themes`.

  `id` is the `data-theme` value the CSS keys on. `base` is the theme's
  base-100 colour as `#rrggbb` hex, used before the stylesheet arrives (launch
  background, `theme-color` meta), so it must match the CSS. `custom` is true
  for themes imported at runtime through `Mydia.Accounts.CustomThemes`; their
  CSS is generated from the stored variables instead of living in the assets.
  """
  @enforce_keys [:id, :label, :scheme, :base]
  defstruct [:id, :label, :scheme, :base, custom: false]

  @type t :: %__MODULE__{
          id: String.t(),
          label: String.t(),
          scheme: :light | :dark,
          base: String.t(),
          custom: boolean()
        }
end
