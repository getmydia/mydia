defmodule Fixture.Config.Schema do
  @moduledoc """
  field :not_a_field, :string
  """
  use Ecto.Schema

  embedded_schema do
    embeds_one :server, Server, on_replace: :update, primary_key: false do
      # field :commented, :string
      field :port, :integer, default: 4000
      field :host, :string
    end

    embeds_one :proxy, Fixture.Config.Schema.Proxy, on_replace: :update

    embeds_many :indexers, Indexer, on_replace: :delete, primary_key: false do
      field :name, :string
      field :type, Ecto.Enum,
        values: [:a, :b]
    end
  end
end
