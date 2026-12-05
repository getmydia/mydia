defmodule Mydia.Repo.Migrations.CreateCustomThemes do
  use Ecto.Migration

  def change do
    create table(:custom_themes, primary_key: false) do
      add :id, :binary_id, primary_key: true
      add :slug, :text, null: false
      add :label, :text, null: false
      add :scheme, :text, null: false
      add :variables, :map, null: false
      add :base, :text, null: false

      timestamps(type: :utc_datetime)
    end

    create unique_index(:custom_themes, [:slug])
  end
end
