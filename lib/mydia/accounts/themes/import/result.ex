defmodule Mydia.Accounts.Themes.Import.Result do
  @moduledoc """
  A successfully parsed daisyUI theme block.

  `variables` holds only validated entries keyed by their full CSS name
  (`--color-base-100`). `base` is `--color-base-100` as `#rrggbb`. `ignored`
  lists keys that were dropped.
  """

  @enforce_keys [:label, :slug, :scheme, :variables, :base]
  defstruct [:label, :slug, :scheme, :variables, :base, ignored: []]

  @type t :: %__MODULE__{
          label: String.t(),
          slug: String.t(),
          scheme: :light | :dark,
          variables: %{String.t() => String.t()},
          base: String.t(),
          ignored: [String.t()]
        }
end
