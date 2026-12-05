defmodule MydiaWeb.AdminSettingsLive.ThemeCollision do
  @moduledoc """
  An import whose slug is already taken: the parsed theme, for the Replace
  prompt, and the CSS it came from, which Replace stores.
  """

  alias Mydia.Accounts.Themes.Import.Result

  @enforce_keys [:result, :css]
  defstruct [:result, :css]

  @type t :: %__MODULE__{result: Result.t(), css: String.t()}
end
