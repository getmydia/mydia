defmodule Fixture.Config.Schema.Proxy do
  use Ecto.Schema

  embedded_schema do
    field :url, :string
    field :bypass, :string
  end

  def changeset(schema, attrs), do: schema
end
