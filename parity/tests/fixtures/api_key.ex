defmodule Fixture.Accounts.ApiKey do
  use Ecto.Schema

  schema "api_keys" do
    field :name, :string
  end
end
