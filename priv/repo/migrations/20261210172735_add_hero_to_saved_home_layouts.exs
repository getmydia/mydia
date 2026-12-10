defmodule Mydia.Repo.Migrations.AddHeroToSavedHomeLayouts do
  use Ecto.Migration
  import Ecto.Query

  @moduledoc """
  Puts the new `"hero"` widget at the top of every saved Home layout, once.

  A saved layout is the explicit list of widget keys a user chose in Customize
  Home, so a widget added to the catalog later never appears for them on its
  own. The trending hero is the point of the wide-screen redesign, so it is
  inserted once here. A user who then hides it keeps it hidden, because this
  never runs again. An empty list (every widget hidden) stays empty, and a
  list that already holds the hero is left where the user put it.

  `preferences` is an Ecto `:map` column: JSON text on SQLite and jsonb on
  PostgreSQL. Rows are read schemaless, decoded when they arrive as a string,
  and written back through `type(^map, :map)` so each adapter's own dumper
  encodes the value the way it stores it.
  """

  def up, do: add_hero()

  # A user may have kept the hero on purpose, so rolling back leaves it.
  def down, do: :ok

  @doc false
  def add_hero do
    from(p in "user_preferences", select: {p.id, p.preferences})
    |> query_repo().all()
    |> Enum.each(fn {id, raw} ->
      prefs = decode(raw)

      case Map.get(prefs, "home_widgets") do
        [_ | _] = widgets ->
          unless "hero" in widgets do
            updated = Map.put(prefs, "home_widgets", ["hero" | widgets])

            from(p in "user_preferences",
              where: p.id == ^id,
              update: [set: [preferences: type(^updated, :map)]]
            )
            |> query_repo().update_all([])
          end

        _ ->
          :ok
      end
    end)

    :ok
  end

  defp decode(raw) when is_map(raw), do: raw

  defp decode(raw) when is_binary(raw) do
    case Jason.decode(raw) do
      {:ok, map} when is_map(map) -> map
      _ -> %{}
    end
  end

  defp decode(_), do: %{}

  # `repo/0` from Ecto.Migration only works inside a migration runner. Tests
  # call `add_hero/0` directly, so fall back to Mydia.Repo outside that context.
  defp query_repo do
    case Process.get(:ecto_migration) do
      %{runner: _} -> repo()
      _ -> Mydia.Repo
    end
  end
end
