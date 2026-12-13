defmodule Mydia.Accounts.UserPreference do
  @moduledoc """
  Schema for user preferences.

  Uses a flexible map column to store all preferences, with typed getter functions
  that provide defaults. This approach allows adding new preference types without
  requiring database migrations.
  """
  use Ecto.Schema
  import Ecto.Changeset

  alias Mydia.Accounts.PosterFields
  alias Mydia.Accounts.Themes
  alias Mydia.Metadata.Countries

  @primary_key {:id, :binary_id, autogenerate: true}
  @foreign_key_type :binary_id

  # Default preference values
  @defaults %{
    "metadata_language" => "en",
    "interface_language" => "auto",
    "theme" => "system",
    "close_manual_search_after_grab" => false,
    "recommendations_expanded" => false,
    "discover_hide_owned" => false,
    "discover_show_ignored" => false,
    "hide_player" => false,
    "player_banner_dismissed" => false,
    "clock_format" => "auto",
    "week_start" => "auto"
  }

  @clock_formats ~w(auto 12 24)
  @week_starts ~w(auto monday sunday)
  # Locales whose "auto" week begins on Sunday; every other locale gets Monday.
  @sunday_locales ~w(en pt_BR)

  # Valid values for each preference
  @valid_languages ~w(en es fr de it pt ja zh ko ru)

  @type t :: %__MODULE__{
          id: binary(),
          preferences: map(),
          user: Mydia.Accounts.User.t() | Ecto.Association.NotLoaded.t(),
          inserted_at: DateTime.t(),
          updated_at: DateTime.t()
        }

  schema "user_preferences" do
    field :preferences, :map, default: %{}

    belongs_to :user, Mydia.Accounts.User

    timestamps(type: :utc_datetime)
  end

  @doc """
  Returns the default preference values.
  """
  def defaults, do: @defaults

  @doc """
  Gets the metadata language preference with default fallback.
  """
  def metadata_language(%__MODULE__{preferences: prefs}) do
    Map.get(prefs, "metadata_language", @defaults["metadata_language"])
  end

  @doc """
  Gets the interface language preference with default fallback.
  """
  def interface_language(%__MODULE__{preferences: prefs}) do
    Map.get(prefs, "interface_language", @defaults["interface_language"])
  end

  @doc "The valid `clock_format` values."
  def clock_formats, do: @clock_formats

  @doc "The valid `week_start` values."
  def week_starts, do: @week_starts

  @doc ~S|The user's week start: `"auto"`, `"monday"` or `"sunday"`. Accepts nil.|
  def week_start(%__MODULE__{preferences: prefs}),
    do: Map.get(prefs || %{}, "week_start", @defaults["week_start"])

  def week_start(nil), do: @defaults["week_start"]

  @doc """
  The first day of the week as `:monday` or `:sunday`. An explicit choice wins;
  `"auto"` follows the interface locale. Accepts a nil preference.
  """
  def resolve_week_start(pref, locale) do
    case week_start(pref) do
      "monday" -> :monday
      "sunday" -> :sunday
      _auto -> if locale in @sunday_locales, do: :sunday, else: :monday
    end
  end

  @doc """
  The user's display time zone, or nil to use the instance zone (`TZ`).
  Read through `Mydia.TimeDisplay`, which also drops zones tzdata no longer knows.
  """
  def time_zone(%__MODULE__{preferences: prefs}), do: Map.get(prefs || %{}, "time_zone")

  @doc ~S|The user's clock: `"auto"`, `"12"` or `"24"`.|
  def clock_format(%__MODULE__{preferences: prefs}),
    do: Map.get(prefs || %{}, "clock_format", @defaults["clock_format"])

  @doc """
  Gets the theme preference with default fallback.
  """
  def theme(%__MODULE__{preferences: prefs}) do
    Map.get(prefs, "theme", @defaults["theme"])
  end

  @doc """
  The resolved theme choice: mode, a light and a dark theme, and corner radius.

  The slots and the radius are deliberately not in `@defaults`: an unset slot
  reads as `Themes.default/1`, so changing a default later reaches every user
  who never picked one.
  """
  def theme_selection(%__MODULE__{preferences: prefs}) do
    prefs = prefs || %{}

    Themes.selection(
      Map.get(prefs, "theme"),
      Map.get(prefs, "light_theme"),
      Map.get(prefs, "dark_theme"),
      Map.get(prefs, "radius")
    )
  end

  @doc """
  Whether the manual search modal should close immediately after a grab.
  """
  def close_manual_search_after_grab?(%__MODULE__{preferences: prefs}) do
    Map.get(prefs, "close_manual_search_after_grab", @defaults["close_manual_search_after_grab"])
  end

  @doc """
  Which parts of a library poster card to render, as atoms in card order.
  See `Mydia.Accounts.PosterFields`.
  """
  def poster_fields(%__MODULE__{preferences: prefs}) do
    PosterFields.resolve(Map.get(prefs || %{}, "poster_fields"))
  end

  @doc """
  Whether the More Like This rail on a show's detail page starts open.

  Only shows collapse the rail. `MydiaWeb.DiscoverComponents.media_rail/1`
  computes `open? = not collapsible or expanded`, and the rail is collapsible
  only for a tv_show, so a movie ignores this value.
  """
  def recommendations_expanded(%__MODULE__{preferences: prefs}) do
    Map.get(prefs, "recommendations_expanded", @defaults["recommendations_expanded"])
  end

  @doc """
  Whether the Discover grid hides titles already in the library.

  Defaults to false. Hiding by default would make a search for an owned title
  render an empty result, which reads as "not available" rather than "you
  already have this".
  """
  def discover_hide_owned(%__MODULE__{preferences: prefs}) do
    Map.get(prefs, "discover_hide_owned", @defaults["discover_hide_owned"])
  end

  @doc """
  Whether Discover puts the user's ignored titles back in the browse grid,
  dimmed with an Unignore action, instead of hiding them.
  """
  def discover_show_ignored(%__MODULE__{preferences: prefs}) do
    case Map.get(prefs || %{}, "discover_show_ignored") do
      nil -> @defaults["discover_show_ignored"]
      value -> value
    end
  end

  @doc """
  The Discover home country, an ISO 3166-1 alpha-2 code, or nil when unset.

  Returns nil rather than a default on purpose: nil means "no home tab". A
  stored code that `Mydia.Metadata.Countries` no longer lists also reads as
  nil, so shrinking that list turns the tab off instead of breaking Discover.
  """
  def discover_home_country(%__MODULE__{preferences: prefs}) do
    code = Map.get(prefs || %{}, "discover_home_country")
    if Countries.valid_code?(code), do: code, else: nil
  end

  @doc """
  The streaming services picked for the Discover country tab, as
  `%{"id" => tmdb_provider_id, "name" => display_name}` maps in the user's
  order. The name is stored so rows stay labelled when the relay is down.

  Empty when no home country is set: services are per region, so they mean
  nothing without one. A malformed stored value also reads as empty.
  """
  def discover_streaming_services(%__MODULE__{preferences: prefs} = pref) do
    value = Map.get(prefs || %{}, "discover_streaming_services")

    if discover_home_country(pref) && valid_services?(value), do: value, else: []
  end

  @doc """
  Per-user override for the target library on add, or nil to inherit the
  instance default.

  These add-option getters return nil rather than a concrete default on
  purpose: nil is the signal `Mydia.Media.AddDefaults` uses to fall through to
  the instance setting. Do not add them to `@defaults`.
  """
  def add_library_path_id(%__MODULE__{preferences: prefs}, :movie),
    do: Map.get(prefs, "add_movie_library_path_id")

  def add_library_path_id(%__MODULE__{preferences: prefs}, :tv_show),
    do: Map.get(prefs, "add_series_library_path_id")

  @doc "Per-user quality profile override on add, or nil to inherit."
  def add_quality_profile_id(%__MODULE__{preferences: prefs}),
    do: Map.get(prefs, "add_quality_profile_id")

  @doc "Per-user monitored override on add, or nil to inherit."
  def add_monitored(%__MODULE__{preferences: prefs}),
    do: Map.get(prefs, "add_monitored")

  @doc "Per-user season monitoring override on add, or nil to inherit."
  def add_season_monitoring(%__MODULE__{preferences: prefs}),
    do: Map.get(prefs, "add_season_monitoring")

  @doc "Per-user search-on-add override, or nil to inherit."
  def add_search_on_add(%__MODULE__{preferences: prefs}),
    do: Map.get(prefs, "add_search_on_add")

  @doc """
  Whether the player's navigation entry points should be hidden.

  Covers the sidebar pill, the mobile dock tab, the dashboard banner and the
  Devices "Web" tile. Play buttons on individual movies and episodes are not
  affected, and `/player` stays reachable: this is a preference, not access
  control.

  The `== true` comparison is deliberate. `preferences` is a free-form map and
  `validate_preferences/1` only runs on writes, so a hand-edited row could hold
  the string "true". Returning that string would reach `not @hide_player` in a
  template, where `not "true"` raises ArgumentError and breaks every render.
  """
  def hide_player?(%__MODULE__{preferences: prefs}) do
    Map.get(prefs, "hide_player", @defaults["hide_player"]) == true
  end

  @doc """
  Whether the user closed the dashboard player banner.

  Independent of `hide_player?/1`: closing the banner never touches the
  navigation, and turning the hide setting off never brings a dismissed banner
  back.
  """
  def player_banner_dismissed?(%__MODULE__{preferences: prefs}) do
    Map.get(prefs, "player_banner_dismissed", @defaults["player_banner_dismissed"]) == true
  end

  @doc """
  Changeset for creating or updating user preferences.

  The `preferences` param should be a map with string keys, e.g.:
  %{"metadata_language" => "en", "theme" => "dark"}
  """
  def changeset(user_preference, attrs) do
    user_preference
    |> cast(attrs, [:preferences])
    |> validate_preferences()
  end

  @doc """
  Updates specific preference keys while preserving others.

  ## Example

      update_preferences(user_pref, %{"theme" => "dark"})
  """
  def update_preferences_changeset(%__MODULE__{} = user_preference, new_prefs)
      when is_map(new_prefs) do
    merged_prefs = Map.merge(user_preference.preferences || %{}, stringify_keys(new_prefs))

    user_preference
    |> cast(%{preferences: merged_prefs}, [:preferences])
    |> validate_preferences()
  end

  @doc """
  Changeset that drops a specific preference key from the preferences map.
  """
  def delete_preference_changeset(%__MODULE__{} = user_preference, key) when is_binary(key) do
    new_prefs = Map.delete(user_preference.preferences || %{}, key)

    user_preference
    |> cast(%{preferences: new_prefs}, [:preferences])
    |> validate_preferences()
  end

  # Validate individual preference values
  defp validate_preferences(changeset) do
    changeset
    |> validate_preference_value("theme", Themes.modes())
    |> validate_theme_slot("light_theme", :light)
    |> validate_theme_slot("dark_theme", :dark)
    |> validate_theme_radius()
    |> validate_preference_value("metadata_language", @valid_languages)
    |> validate_interface_language()
    |> validate_preference_value("close_manual_search_after_grab", [true, false])
    |> validate_preference_value("recommendations_expanded", [true, false])
    |> validate_preference_value("discover_hide_owned", [true, false])
    |> validate_preference_value("discover_show_ignored", [true, false])
    |> validate_discover_home_country()
    |> validate_discover_streaming_services()
    |> validate_preference_value("add_monitored", [true, false])
    |> validate_preference_value("add_search_on_add", [true, false])
    |> validate_preference_value(
      "add_season_monitoring",
      Mydia.Config.Schema.season_monitoring_values()
    )
    |> validate_preference_value("hide_player", [true, false])
    |> validate_preference_value("player_banner_dismissed", [true, false])
    |> validate_preference_value("clock_format", @clock_formats)
    |> validate_preference_value("week_start", @week_starts)
    |> validate_time_zone()
    |> validate_home_widgets()
    |> validate_poster_fields()
    |> validate_library_listing()
  end

  # Same stale-value rule as validate_time_zone/1: a locale whose translation a
  # later release drops must not fail unrelated saves. Mydia.Locale treats it
  # as "auto". Only a new or changed value is checked.
  defp validate_interface_language(changeset) do
    with prefs when is_map(prefs) <- get_change(changeset, :preferences),
         value when not is_nil(value) <- Map.get(prefs, "interface_language"),
         false <- value == Map.get(changeset.data.preferences || %{}, "interface_language"),
         false <- value == "auto" or Mydia.Locale.available?(value) do
      add_error(
        changeset,
        :preferences,
        "invalid value for interface_language: #{inspect(value)}"
      )
    else
      _ -> changeset
    end
  end

  # Same stale-value rule as validate_poster_fields/1: a stored zone tzdata
  # later drops must not fail unrelated saves, so only a changed value is checked.
  defp validate_time_zone(changeset) do
    with prefs when is_map(prefs) <- get_change(changeset, :preferences),
         value when not is_nil(value) <- Map.get(prefs, "time_zone"),
         false <- value == Map.get(changeset.data.preferences || %{}, "time_zone"),
         :error <- Mydia.TimeDisplay.parse_time_zone(value) do
      add_error(changeset, :preferences, "invalid value for time_zone: #{inspect(value)}")
    else
      _ -> changeset
    end
  end

  # Same stale-value rule as validate_poster_fields/1: a stored code that a
  # later release drops from Countries must not fail every unrelated save,
  # because update_preferences_changeset/2 re-validates the merged map. Only a
  # new or changed value is checked.

  # Same stale-value rule as validate_discover_home_country/1.
  defp validate_discover_streaming_services(changeset) do
    with prefs when is_map(prefs) <- get_change(changeset, :preferences),
         value when not is_nil(value) <- Map.get(prefs, "discover_streaming_services"),
         false <-
           value == Map.get(changeset.data.preferences || %{}, "discover_streaming_services"),
         false <- valid_services?(value) do
      add_error(
        changeset,
        :preferences,
        "invalid value for discover_streaming_services: #{inspect(value)}"
      )
    else
      _ -> changeset
    end
  end

  defp valid_services?(value) when is_list(value) do
    Enum.all?(value, &valid_service?/1) and
      length(value) == length(Enum.uniq_by(value, & &1["id"]))
  end

  defp valid_services?(_value), do: false

  defp valid_service?(%{"id" => id, "name" => name})
       when is_integer(id) and id > 0 and is_binary(name),
       do: String.trim(name) != ""

  defp valid_service?(_), do: false

  # The library pages' remembered sort and filters, keyed by page
  # ("movies", "tv_shows", "section:<id>"). Values are URL query pairs that
  # MydiaWeb.MediaLive.Index.ListingParams re-validates on read, so only the
  # shape is checked here. Only a new or changed value is checked.
  defp validate_library_listing(changeset) do
    with prefs when is_map(prefs) <- get_change(changeset, :preferences),
         value when not is_nil(value) <- Map.get(prefs, "library_listing"),
         false <- value == Map.get(changeset.data.preferences || %{}, "library_listing"),
         false <- valid_library_listing?(value) do
      add_error(changeset, :preferences, "invalid value for library_listing: #{inspect(value)}")
    else
      _ -> changeset
    end
  end

  defp string_pairs?(pairs) when is_map(pairs),
    do: Enum.all?(pairs, fn {k, v} -> is_binary(k) and is_binary(v) end)

  defp string_pairs?(_pairs), do: false

  @doc "Whether `value` is a well-formed `library_listing` preference."
  @spec valid_library_listing?(term()) :: boolean()
  def valid_library_listing?(value) when is_map(value) do
    Enum.all?(value, fn {page, pairs} ->
      is_binary(page) and valid_library_listing_entry?(pairs)
    end)
  end

  def valid_library_listing?(_value), do: false

  @doc "Whether `pairs` is a well-formed entry of one library page: string keys to string values."
  @spec valid_library_listing_entry?(term()) :: boolean()
  def valid_library_listing_entry?(pairs), do: string_pairs?(pairs)

  # Same stale-value rule as validate_poster_fields/1: a theme a later release
  # drops from Themes must not fail every unrelated save. Only a new or
  # changed value is checked, and it must belong to the slot's scheme.
  defp validate_theme_slot(changeset, key, scheme) do
    with prefs when is_map(prefs) <- get_change(changeset, :preferences),
         value when not is_nil(value) <- Map.get(prefs, key),
         false <- value == Map.get(changeset.data.preferences || %{}, key),
         false <- Themes.valid_id?(value, scheme) do
      add_error(changeset, :preferences, "invalid value for #{key}: #{inspect(value)}")
    else
      _ -> changeset
    end
  end

  # Same stale-value rule as validate_theme_slot/3.
  defp validate_theme_radius(changeset) do
    with prefs when is_map(prefs) <- get_change(changeset, :preferences),
         value when not is_nil(value) <- Map.get(prefs, "radius"),
         false <- value == Map.get(changeset.data.preferences || %{}, "radius"),
         false <- value in Themes.radii() do
      add_error(changeset, :preferences, "invalid value for radius: #{inspect(value)}")
    else
      _ -> changeset
    end
  end

  defp validate_discover_home_country(changeset) do
    with prefs when is_map(prefs) <- get_change(changeset, :preferences),
         value when not is_nil(value) <- Map.get(prefs, "discover_home_country"),
         false <- value == Map.get(changeset.data.preferences || %{}, "discover_home_country"),
         false <- Countries.valid_code?(value) do
      add_error(
        changeset,
        :preferences,
        "invalid value for discover_home_country: #{inspect(value)}"
      )
    else
      _ -> changeset
    end
  end

  # A stored `poster_fields` value that a later release removes from
  # `PosterFields`'s catalog must not fail every subsequent unrelated save
  # (theme, ...). `update_preferences_changeset/2` merges the
  # stored map with the delta before validating, so an untouched stale value
  # would otherwise be re-validated on every write. Skip validation when the
  # value is unchanged from what is already on the row; only a new or changed
  # value is checked against the current catalog.
  defp validate_poster_fields(changeset) do
    case get_change(changeset, :preferences) do
      nil ->
        changeset

      prefs when is_map(prefs) ->
        value = Map.get(prefs, "poster_fields")
        stored_value = Map.get(changeset.data.preferences || %{}, "poster_fields")

        cond do
          is_nil(value) ->
            changeset

          value == stored_value ->
            changeset

          is_list(value) ->
            valid_keys = PosterFields.valid_key_strings()
            all_strings? = Enum.all?(value, &is_binary/1)
            all_known? = Enum.all?(value, &(&1 in valid_keys))
            no_duplicates? = length(value) == length(Enum.uniq(value))

            if all_strings? and all_known? and no_duplicates? do
              changeset
            else
              add_error(
                changeset,
                :preferences,
                "invalid value for poster_fields: #{inspect(value)}"
              )
            end

          true ->
            add_error(
              changeset,
              :preferences,
              "invalid value for poster_fields: #{inspect(value)}"
            )
        end

      _ ->
        changeset
    end
  end

  defp validate_home_widgets(changeset) do
    case get_change(changeset, :preferences) do
      nil ->
        changeset

      prefs when is_map(prefs) ->
        case Map.get(prefs, "home_widgets") do
          nil ->
            changeset

          widgets when is_list(widgets) ->
            valid_keys = Mydia.Accounts.HomeLayout.valid_key_strings()
            all_strings? = Enum.all?(widgets, &is_binary/1)
            all_known? = Enum.all?(widgets, &(&1 in valid_keys))
            no_duplicates? = length(widgets) == length(Enum.uniq(widgets))

            if all_strings? and all_known? and no_duplicates? do
              changeset
            else
              add_error(
                changeset,
                :preferences,
                "invalid value for home_widgets: #{inspect(widgets)}"
              )
            end

          invalid ->
            add_error(
              changeset,
              :preferences,
              "invalid value for home_widgets: #{inspect(invalid)}"
            )
        end

      _ ->
        changeset
    end
  end

  defp validate_preference_value(changeset, key, valid_values) do
    case get_change(changeset, :preferences) do
      nil ->
        changeset

      prefs when is_map(prefs) ->
        value = Map.get(prefs, key)

        cond do
          is_nil(value) ->
            changeset

          Enum.member?(valid_values, value) ->
            changeset

          true ->
            add_error(
              changeset,
              :preferences,
              "invalid value for #{key}: #{inspect(value)}"
            )
        end

      _ ->
        changeset
    end
  end

  defp stringify_keys(map) when is_map(map) do
    Map.new(map, fn {k, v} -> {to_string(k), v} end)
  end
end
