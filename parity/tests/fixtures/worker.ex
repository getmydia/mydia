defmodule Fixture.Jobs.Real do
  @moduledoc """
  Do not `use Oban.Worker` in docs.
  """
  use Oban.Worker, queue: :media
end
