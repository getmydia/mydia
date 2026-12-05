defmodule Mydia.Accounts.CustomThemesTest do
  use Mydia.DataCase, async: false

  import Mydia.AccountsFixtures

  alias Mydia.Accounts.CustomTheme
  alias Mydia.Accounts.CustomThemes
  alias Mydia.Accounts.Themes.Import
  alias Mydia.Accounts.UserPreference
  alias Mydia.Repo

  @css Mydia.ThemeFixtures.theme_css()

  @css_light_variant String.replace(@css, "color-scheme: dark;", "color-scheme: light;")

  setup do
    CustomThemes.reset_cache()
    on_exit(&CustomThemes.reset_cache/0)
    :ok
  end

  test "import stores the parsed theme and list returns it" do
    assert {:ok, t} = CustomThemes.import(@css)
    assert t.slug == "harbor-dusk" and t.scheme == "dark" and t.base =~ ~r/^#[0-9a-f]{6}$/
    assert CustomTheme.theme_id(t) == "custom-harbor-dusk"
    assert [%{slug: "harbor-dusk"}] = CustomThemes.list()
    assert %CustomTheme{slug: "harbor-dusk"} = CustomThemes.get_by_slug("harbor-dusk")
    assert CustomThemes.get_by_slug("nope") == nil
  end

  test "a colliding slug needs replace" do
    {:ok, _} = CustomThemes.import(@css)

    assert {:error, :exists, %Import.Result{slug: "harbor-dusk"}} =
             CustomThemes.import(String.replace(@css, "Harbor Dusk", "harbor-dusk"))

    assert {:ok, t} = CustomThemes.import(@css_light_variant, replace: true)
    assert t.scheme == "light" and length(CustomThemes.list()) == 1
  end

  test "parse errors pass through" do
    assert {:error, [_ | _]} = CustomThemes.import("nonsense")
  end

  test "an over-long label comes back as a changeset error" do
    css = String.replace(@css, "Harbor Dusk", String.duplicate("a", 61))
    assert {:error, %Ecto.Changeset{} = cs} = CustomThemes.import(css)
    assert %{label: [_ | _]} = errors_on(cs)
  end

  test "rename keeps the slug" do
    {:ok, t} = CustomThemes.import(@css)
    assert {:ok, renamed} = CustomThemes.rename(t, "Quay Night")
    assert renamed.label == "Quay Night" and renamed.slug == "harbor-dusk"
    assert [%{label: "Quay Night"}] = CustomThemes.list()
  end

  test "rename rejects an empty or 61-char label" do
    {:ok, t} = CustomThemes.import(@css)
    assert {:error, %Ecto.Changeset{}} = CustomThemes.rename(t, "")
    assert {:error, %Ecto.Changeset{}} = CustomThemes.rename(t, String.duplicate("a", 61))
  end

  test "rename and import refuse a label that would break the export" do
    {:ok, t} = CustomThemes.import(@css)

    for bad <- ["Ocean; Night", "Ocean {Night}", "Ocean \\ Night", "Ocean\tNight"] do
      assert {:error, %Ecto.Changeset{} = cs} = CustomThemes.rename(t, bad)
      assert %{label: [msg]} = errors_on(cs)
      assert msg =~ "can't contain"
    end

    css = String.replace(@css, "Harbor Dusk", "Pier \\ Night")
    assert {:error, %Ecto.Changeset{} = cs} = CustomThemes.import(css)
    assert %{label: [_]} = errors_on(cs)
  end

  test "an apostrophe in the label survives the export round trip" do
    {:ok, t} = CustomThemes.import(@css)
    {:ok, t} = CustomThemes.rename(t, "Captain's Harbor")
    assert {:ok, r} = t |> CustomThemes.export() |> Import.parse()
    assert r.label == "Captain's Harbor"
    assert r.variables == t.variables
  end

  test "import refuses a new theme once the cap is reached, but still replaces" do
    now = DateTime.utc_now(:second)

    rows =
      for n <- 1..CustomThemes.max_themes() do
        %{
          id: Ecto.UUID.generate(),
          slug: "filler-#{n}",
          label: "Filler #{n}",
          scheme: "dark",
          variables: %{"--color-base-100" => "#000000"},
          base: "#000000",
          inserted_at: now,
          updated_at: now
        }
      end

    Repo.insert_all(CustomTheme, rows)
    CustomThemes.reset_cache()

    assert {:error, [msg]} = CustomThemes.import(@css)
    assert msg =~ "50"
    assert length(CustomThemes.list()) == 50

    css = String.replace(@css, "Harbor Dusk", "Filler 1")
    assert {:ok, %CustomTheme{slug: "filler-1"}} = CustomThemes.import(css, replace: true)
    assert length(CustomThemes.list()) == 50
  end

  test "delete removes it from list" do
    {:ok, t} = CustomThemes.import(@css)
    assert {:ok, _} = CustomThemes.delete(t)
    assert CustomThemes.list() == []
  end

  test "deleting a row someone else already deleted returns an error, not a raise" do
    {:ok, t} = CustomThemes.import(@css)
    Repo.delete_all(CustomTheme)
    assert {:error, %Ecto.Changeset{}} = CustomThemes.delete(t)
  end

  test "a load that raced a write never publishes its older rows" do
    {:ok, _} = CustomThemes.import(@css)
    sync_listener()
    CustomThemes.erase_cache()

    # Simulates a write that commits after this load's query has read its rows
    # but before the load stores them: the handler runs in the loading process
    # straight after the custom_themes query.
    test_pid = self()
    handler = "custom-themes-race-#{System.unique_integer()}"

    :telemetry.attach(
      handler,
      [:mydia, :repo, :query],
      fn _event, _measurements, %{source: "custom_themes"}, _config ->
        if self() == test_pid and Process.delete(:raced) == nil do
          Process.put(:raced, true)
          Repo.delete_all(CustomTheme)
          CustomThemes.erase_cache()
        end
      end,
      nil
    )

    try do
      assert [%{slug: "harbor-dusk"}] = CustomThemes.list()
    after
      :telemetry.detach(handler)
    end

    assert CustomThemes.list() == []
  end

  test "an entry cached under an older generation is a miss" do
    {:ok, _} = CustomThemes.import(@css)
    sync_listener()
    assert length(CustomThemes.list()) == 1

    # What a write does before it erases: bump the generation. The entry that a
    # slower loader put afterwards stays in the cache, tagged with the old one.
    Repo.delete_all(CustomTheme)
    :persistent_term.put({CustomThemes, :generation}, System.unique_integer([:monotonic]))

    assert CustomThemes.list() == []
  end

  test "list reloads after the cache is reset without a write" do
    {:ok, _} = CustomThemes.import(@css)
    sync_listener()
    _ = CustomThemes.list()
    Repo.delete_all(CustomTheme)
    assert length(CustomThemes.list()) == 1
    CustomThemes.reset_cache()
    assert CustomThemes.list() == []
  end

  test "the cache listener erases the key on a broadcast" do
    {:ok, _} = CustomThemes.import(@css)
    sync_listener()
    _ = CustomThemes.list()
    Repo.delete_all(CustomTheme)
    assert length(CustomThemes.list()) == 1

    Phoenix.PubSub.broadcast(Mydia.PubSub, "custom_themes", {:custom_themes_changed})
    sync_listener()
    assert CustomThemes.list() == []
  end

  # A synchronous round trip, so the listener has processed every broadcast
  # sent before it (import broadcasts one too).
  defp sync_listener, do: _ = :sys.get_state(Mydia.Accounts.CustomThemes.CacheListener)

  test "selection_count counts both slots" do
    {:ok, t} = CustomThemes.import(@css)
    id = CustomTheme.theme_id(t)

    for prefs <- [
          %{"dark_theme" => id},
          %{"dark_theme" => id},
          %{"light_theme" => id},
          %{"dark_theme" => "dracula"}
        ] do
      Repo.insert!(%UserPreference{user_id: user_fixture().id, preferences: prefs})
    end

    assert CustomThemes.selection_count(t) == 3
  end

  test "selection_counts counts a user with the theme in both slots once" do
    {:ok, t} = CustomThemes.import(@css)
    id = CustomTheme.theme_id(t)

    Repo.insert!(%UserPreference{
      user_id: user_fixture().id,
      preferences: %{"light_theme" => id, "dark_theme" => id}
    })

    assert CustomThemes.selection_counts()[id] == 1
  end

  test "renaming a theme deleted elsewhere returns an error instead of raising" do
    {:ok, t} = CustomThemes.import(@css)
    {:ok, _} = CustomThemes.delete(t)

    assert {:error, %Ecto.Changeset{} = changeset} = CustomThemes.rename(t, "Quay Night")
    assert {"no longer exists", _} = changeset.errors[:slug]
  end

  test "export round-trips" do
    {:ok, t} = CustomThemes.import(@css)
    out = CustomThemes.export(t)
    assert out =~ ~s(@plugin "daisyui/theme" {)
    assert out =~ "color-scheme: dark;"
    assert {:ok, r} = Import.parse(out)
    assert {r.label, r.slug, r.variables} == {t.label, t.slug, t.variables}
  end
end
