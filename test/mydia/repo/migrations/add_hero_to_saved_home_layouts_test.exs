defmodule Mydia.Repo.Migrations.AddHeroToSavedHomeLayoutsTest do
  use Mydia.DataCase, async: false

  import Mydia.AccountsFixtures

  alias Mydia.Accounts
  alias Mydia.Accounts.UserPreference

  # Migration modules are not compiled into the app, so load the file before
  # referencing it. The rewrite is exercised through `add_hero/0` rather than
  # Ecto.Migrator, which deadlocks against the DataCase sandbox on PostgreSQL.
  unless Code.ensure_loaded?(Mydia.Repo.Migrations.AddHeroToSavedHomeLayouts) do
    Code.require_file("priv/repo/migrations/20261210172735_add_hero_to_saved_home_layouts.exs")
  end

  alias Mydia.Repo.Migrations.AddHeroToSavedHomeLayouts

  defp user_with_preferences(prefs) do
    user = user_fixture()

    user
    |> Accounts.get_user_preference!()
    |> Ecto.Changeset.change(preferences: prefs)
    |> Repo.update!()

    user
  end

  defp stored(user), do: Repo.get_by!(UserPreference, user_id: user.id).preferences

  test "puts the hero first in a saved layout" do
    user = user_with_preferences(%{"home_widgets" => ["recently_added"], "theme" => "dark"})

    AddHeroToSavedHomeLayouts.add_hero()

    assert stored(user) == %{"home_widgets" => ["hero", "recently_added"], "theme" => "dark"}
  end

  test "leaves an empty layout empty" do
    user = user_with_preferences(%{"home_widgets" => []})

    AddHeroToSavedHomeLayouts.add_hero()

    assert stored(user) == %{"home_widgets" => []}
  end

  test "keeps a layout that already holds the hero where the user put it" do
    user = user_with_preferences(%{"home_widgets" => ["recently_added", "hero"]})

    AddHeroToSavedHomeLayouts.add_hero()

    assert stored(user) == %{"home_widgets" => ["recently_added", "hero"]}
  end

  test "leaves rows without a saved layout untouched" do
    user = user_with_preferences(%{"theme" => "light"})

    AddHeroToSavedHomeLayouts.add_hero()

    assert stored(user) == %{"theme" => "light"}
  end

  test "running twice gives the same result" do
    user = user_with_preferences(%{"home_widgets" => ["quick_actions", "trending_tv"]})

    AddHeroToSavedHomeLayouts.add_hero()
    AddHeroToSavedHomeLayouts.add_hero()

    assert stored(user) == %{"home_widgets" => ["hero", "quick_actions", "trending_tv"]}
  end
end
