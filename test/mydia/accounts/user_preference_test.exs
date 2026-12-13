defmodule Mydia.Accounts.UserPreferenceTest do
  use Mydia.DataCase, async: true

  import Mydia.AccountsFixtures
  import Mydia.SettingsFixtures

  alias Mydia.Accounts
  alias Mydia.Accounts.UserPreference

  describe "discover_show_ignored" do
    test "defaults to false" do
      assert UserPreference.discover_show_ignored(%UserPreference{preferences: %{}}) == false
    end

    test "a stored nil reads as false" do
      pref = %UserPreference{preferences: %{"discover_show_ignored" => nil}}

      assert UserPreference.discover_show_ignored(pref) == false
    end

    test "reads back a stored true" do
      pref = %UserPreference{preferences: %{"discover_show_ignored" => true}}

      assert UserPreference.discover_show_ignored(pref) == true
    end

    test "rejects a non-boolean" do
      pref = Accounts.get_user_preference!(user_fixture())

      changeset =
        UserPreference.changeset(pref, %{"preferences" => %{"discover_show_ignored" => "yes"}})

      refute changeset.valid?
    end
  end

  describe "add-option getters" do
    test "return nil when unset, meaning inherit" do
      pref = %UserPreference{preferences: %{}}

      assert UserPreference.add_library_path_id(pref, :movie) == nil
      assert UserPreference.add_library_path_id(pref, :tv_show) == nil
      assert UserPreference.add_quality_profile_id(pref) == nil
      assert UserPreference.add_monitored(pref) == nil
      assert UserPreference.add_season_monitoring(pref) == nil
      assert UserPreference.add_search_on_add(pref) == nil
    end

    test "read movie and series library paths from separate keys" do
      pref = %UserPreference{
        preferences: %{
          "add_movie_library_path_id" => "movie-lib",
          "add_series_library_path_id" => "series-lib"
        }
      }

      assert UserPreference.add_library_path_id(pref, :movie) == "movie-lib"
      assert UserPreference.add_library_path_id(pref, :tv_show) == "series-lib"
    end
  end

  describe "validation" do
    test "rejects an unsupported season monitoring value" do
      changeset =
        UserPreference.changeset(%UserPreference{}, %{
          preferences: %{"add_season_monitoring" => "sometimes"}
        })

      refute changeset.valid?
    end

    test "accepts every supported season monitoring value" do
      for value <- ["all", "first", "future", "none"] do
        changeset =
          UserPreference.changeset(%UserPreference{}, %{
            preferences: %{"add_season_monitoring" => value}
          })

        assert changeset.valid?, "expected #{value} to be accepted"
      end
    end

    test "rejects a non-boolean add_monitored" do
      changeset =
        UserPreference.changeset(%UserPreference{}, %{
          preferences: %{"add_monitored" => "yes"}
        })

      refute changeset.valid?
    end
  end

  describe "home_widgets validation" do
    test "accepts a valid list of known widget strings" do
      changeset =
        UserPreference.changeset(%UserPreference{}, %{
          preferences: %{"home_widgets" => ["library_stats", "trending_movies"]}
        })

      assert changeset.valid?
    end

    test "accepts an empty list" do
      changeset =
        UserPreference.changeset(%UserPreference{}, %{
          preferences: %{"home_widgets" => []}
        })

      assert changeset.valid?
    end

    test "rejects unknown widget keys" do
      changeset =
        UserPreference.changeset(%UserPreference{}, %{
          preferences: %{"home_widgets" => ["library_stats", "invalid_key"]}
        })

      refute changeset.valid?
      assert %{preferences: [_ | _]} = errors_on(changeset)
    end

    test "rejects duplicate widget keys" do
      changeset =
        UserPreference.changeset(%UserPreference{}, %{
          preferences: %{"home_widgets" => ["library_stats", "library_stats"]}
        })

      refute changeset.valid?
      assert %{preferences: [_ | _]} = errors_on(changeset)
    end

    test "rejects non-list and non-string elements" do
      for invalid <- ["library_stats", 123, [:library_stats], [123]] do
        changeset =
          UserPreference.changeset(%UserPreference{}, %{
            preferences: %{"home_widgets" => invalid}
          })

        refute changeset.valid?, "expected #{inspect(invalid)} to be invalid"
      end
    end
  end

  describe "delete_preference_changeset/2" do
    test "removes the given key from preferences" do
      pref = %UserPreference{
        preferences: %{"theme" => "dark", "home_widgets" => ["library_stats"]}
      }

      changeset = UserPreference.delete_preference_changeset(pref, "home_widgets")

      assert changeset.valid?
      assert Ecto.Changeset.get_change(changeset, :preferences) == %{"theme" => "dark"}
    end
  end

  describe "update_preference/2 reference validation" do
    test "rejects a quality profile id that does not exist" do
      user = user_fixture()
      pref = Accounts.get_user_preference!(user)

      assert {:error, changeset} =
               Accounts.update_preference(pref, %{
                 "preferences" => %{"add_quality_profile_id" => Ecto.UUID.generate()}
               })

      refute changeset.valid?
    end

    test "accepts a quality profile id that exists" do
      user = user_fixture()
      profile = quality_profile_fixture()
      pref = Accounts.get_user_preference!(user)

      assert {:ok, updated} =
               Accounts.update_preference(pref, %{
                 "preferences" => %{"add_quality_profile_id" => profile.id}
               })

      assert UserPreference.add_quality_profile_id(updated) == profile.id
    end

    test "does not re-validate a stale reference when saving an unrelated preference" do
      user = user_fixture()
      profile = quality_profile_fixture()
      pref = Accounts.get_user_preference!(user)

      {:ok, pref} =
        Accounts.update_preference(pref, %{
          "preferences" => %{"add_quality_profile_id" => profile.id}
        })

      # Simulate an admin deleting the profile out of band, after it was
      # already stored as a valid reference.
      Mydia.Repo.delete!(profile)

      assert {:ok, updated} = Accounts.update_preference(pref, %{"theme" => "dark"})
      assert UserPreference.theme(updated) == "dark"
      assert UserPreference.add_quality_profile_id(updated) == profile.id
    end

    test "rejects a malformed id instead of raising" do
      user = user_fixture()
      pref = Accounts.get_user_preference!(user)

      assert {:error, changeset} =
               Accounts.update_preference(pref, %{
                 "preferences" => %{"add_quality_profile_id" => "not-a-uuid"}
               })

      refute changeset.valid?
    end

    test "rejects a series-only library path stored as the movie override" do
      user = user_fixture()
      series_library = library_path_fixture(%{type: "series"})
      pref = Accounts.get_user_preference!(user)

      assert {:error, changeset} =
               Accounts.update_preference(pref, %{
                 "preferences" => %{"add_movie_library_path_id" => series_library.id}
               })

      refute changeset.valid?
    end

    test "accepts a mixed-type library path under either add-option key" do
      user = user_fixture()
      mixed_library = library_path_fixture(%{type: "mixed"})
      pref = Accounts.get_user_preference!(user)

      assert {:ok, pref} =
               Accounts.update_preference(pref, %{
                 "preferences" => %{"add_movie_library_path_id" => mixed_library.id}
               })

      assert UserPreference.add_library_path_id(pref, :movie) == mixed_library.id

      assert {:ok, pref} =
               Accounts.update_preference(pref, %{
                 "preferences" => %{"add_series_library_path_id" => mixed_library.id}
               })

      assert UserPreference.add_library_path_id(pref, :tv_show) == mixed_library.id
    end
  end

  test "a stored grid_density key from an older release does not block other writes" do
    pref = %UserPreference{preferences: %{"grid_density" => "dense", "theme" => "system"}}

    changeset = UserPreference.update_preferences_changeset(pref, %{"theme" => "dark"})

    assert changeset.valid?
  end

  describe "discover_home_country" do
    test "is nil when unset" do
      assert UserPreference.discover_home_country(%UserPreference{preferences: %{}}) == nil
    end

    test "accepts a listed code and reads it back" do
      changeset =
        UserPreference.changeset(%UserPreference{}, %{
          preferences: %{"discover_home_country" => "CA"}
        })

      assert changeset.valid?

      pref = %UserPreference{preferences: %{"discover_home_country" => "CA"}}
      assert UserPreference.discover_home_country(pref) == "CA"
    end

    test "rejects an unlisted or lowercase code" do
      for value <- ["XX", "ca", 42] do
        changeset =
          UserPreference.changeset(%UserPreference{}, %{
            preferences: %{"discover_home_country" => value}
          })

        refute changeset.valid?, "expected #{inspect(value)} to be rejected"
      end
    end

    test "nil clears it" do
      pref = %UserPreference{preferences: %{"discover_home_country" => "CA"}}

      changeset =
        UserPreference.update_preferences_changeset(pref, %{"discover_home_country" => nil})

      assert changeset.valid?
    end

    test "a stored code that is no longer listed reads as nil" do
      pref = %UserPreference{preferences: %{"discover_home_country" => "ZZ"}}
      assert UserPreference.discover_home_country(pref) == nil
    end

    test "a stale stored code does not block an unrelated save" do
      pref = %UserPreference{preferences: %{"discover_home_country" => "ZZ"}}
      changeset = UserPreference.update_preferences_changeset(pref, %{"theme" => "dark"})

      assert changeset.valid?
    end
  end

  describe "discover_streaming_services" do
    defp services_changeset(value, stored \\ %{}) do
      UserPreference.update_preferences_changeset(
        %UserPreference{preferences: stored},
        %{"discover_streaming_services" => value}
      )
    end

    test "accepts a list of id/name maps" do
      assert services_changeset([%{"id" => 8001, "name" => "Maplestream"}]).valid?
      assert services_changeset([]).valid?
      assert services_changeset(nil).valid?
    end

    test "rejects bad ids, blank names, duplicates and non-lists" do
      refute services_changeset([%{"id" => 0, "name" => "Maplestream"}]).valid?
      refute services_changeset([%{"id" => "8001", "name" => "Maplestream"}]).valid?
      refute services_changeset([%{"id" => 8001, "name" => ""}]).valid?
      refute services_changeset([%{"id" => 8001}]).valid?

      refute services_changeset([
               %{"id" => 8001, "name" => "Maplestream"},
               %{"id" => 8001, "name" => "Maplestream"}
             ]).valid?

      refute services_changeset("8001").valid?
    end

    test "an unchanged stored value is not re-validated" do
      stale = [%{"id" => 8001}]

      changeset =
        UserPreference.update_preferences_changeset(
          %UserPreference{preferences: %{"discover_streaming_services" => stale}},
          %{"theme" => "dark"}
        )

      assert changeset.valid?
    end

    test "the accessor needs a home country" do
      services = [%{"id" => 8001, "name" => "Maplestream"}]

      assert UserPreference.discover_streaming_services(%UserPreference{
               preferences: %{
                 "discover_home_country" => "CA",
                 "discover_streaming_services" => services
               }
             }) == services

      assert UserPreference.discover_streaming_services(%UserPreference{
               preferences: %{"discover_streaming_services" => services}
             }) == []

      assert UserPreference.discover_streaming_services(%UserPreference{
               preferences: %{
                 "discover_home_country" => "CA",
                 "discover_streaming_services" => "junk"
               }
             }) == []
    end
  end

  describe "time display preferences" do
    test "getters default to the server zone (nil) and auto" do
      pref = %UserPreference{preferences: %{}}
      assert UserPreference.time_zone(pref) == nil
      assert UserPreference.clock_format(pref) == "auto"
    end

    test "valid values pass, invalid ones are rejected" do
      base = %UserPreference{preferences: %{}}

      assert UserPreference.update_preferences_changeset(base, %{
               "time_zone" => "Europe/Rome",
               "clock_format" => "24"
             }).valid?

      assert UserPreference.update_preferences_changeset(base, %{"time_zone" => nil}).valid?

      refute UserPreference.update_preferences_changeset(base, %{"time_zone" => "Mars/Olympus"}).valid?

      refute UserPreference.update_preferences_changeset(base, %{"clock_format" => "13"}).valid?
    end
  end

  describe "week start" do
    test "week_starts lists the options and the getter defaults to auto" do
      assert UserPreference.week_starts() == ["auto", "monday", "sunday"]
      assert UserPreference.week_start(nil) == "auto"
      assert UserPreference.week_start(%UserPreference{preferences: %{}}) == "auto"
    end

    test "changeset accepts sunday and rejects tuesday" do
      base = %UserPreference{preferences: %{}}

      assert UserPreference.update_preferences_changeset(base, %{"week_start" => "sunday"}).valid?

      changeset = UserPreference.update_preferences_changeset(base, %{"week_start" => "tuesday"})
      refute changeset.valid?
      assert Keyword.has_key?(changeset.errors, :preferences)
    end

    test "auto resolves by locale; an explicit choice wins" do
      assert UserPreference.resolve_week_start(nil, "en") == :sunday
      assert UserPreference.resolve_week_start(nil, "pt_BR") == :sunday
      assert UserPreference.resolve_week_start(nil, "es") == :monday

      mon = %UserPreference{preferences: %{"week_start" => "monday"}}
      sun = %UserPreference{preferences: %{"week_start" => "sunday"}}
      auto = %UserPreference{preferences: %{}}
      assert UserPreference.resolve_week_start(mon, "en") == :monday
      assert UserPreference.resolve_week_start(sun, "es") == :sunday
      assert UserPreference.resolve_week_start(auto, "en") == :sunday
    end
  end

  describe "interface_language" do
    test "defaults to auto" do
      assert UserPreference.interface_language(%UserPreference{preferences: %{}}) == "auto"
    end

    test "accepts auto and available locales, rejects others" do
      for value <- ["auto", "en", "es"] do
        cs =
          UserPreference.changeset(%UserPreference{}, %{
            preferences: %{"interface_language" => value}
          })

        assert cs.valid?, "expected #{value} to be valid"
      end

      cs =
        UserPreference.changeset(%UserPreference{}, %{
          preferences: %{"interface_language" => "xx"}
        })

      refute cs.valid?
    end

    test "a stored locale that is no longer available does not block other saves" do
      pref = %UserPreference{preferences: %{"interface_language" => "ko"}}
      cs = UserPreference.update_preferences_changeset(pref, %{"theme" => "dark"})
      assert cs.valid?
    end
  end
end
