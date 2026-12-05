defmodule Mydia.Accounts.CustomThemes do
  @moduledoc """
  Instance-wide custom themes: import, rename, delete, export.

  `list/0` is served from a `:persistent_term` cache because every page render
  needs it. Writes erase the cache and broadcast on the `"custom_themes"`
  topic so other nodes drop theirs too.
  """
  import Ecto.Query, warn: false

  require Logger

  alias Mydia.Accounts.CustomTheme
  alias Mydia.Accounts.Themes.Import
  alias Mydia.Accounts.UserPreference
  alias Mydia.Repo

  @cache_key {__MODULE__, :themes}
  @generation_key {__MODULE__, :generation}
  @topic "custom_themes"
  @max_themes 50

  def topic, do: @topic

  @doc "How many custom themes an instance may hold."
  @spec max_themes() :: pos_integer()
  def max_themes, do: @max_themes

  @doc "All custom themes ordered by label, from the cache."
  @spec list() :: [CustomTheme.t()]
  def list do
    generation = :persistent_term.get(@generation_key, nil)

    case :persistent_term.get(@cache_key, nil) do
      {^generation, themes} -> themes
      _missing_or_stale -> load(generation)
    end
  end

  # A failed load (outage, no sandbox access) must not break every page, and
  # must not be cached, so the next call retries.
  #
  # A write can commit after the query read its rows but before the put. Every
  # erase bumps the generation first, and the entry is tagged with the
  # generation read before the query, so `list/0` treats an entry from an older
  # generation as a miss. A stale put that lands after an erase, or survives a
  # killed loader, is therefore never served.
  defp load(generation) do
    themes = Repo.all(from t in CustomTheme, order_by: [asc: t.label, asc: t.slug])
    :persistent_term.put(@cache_key, {generation, themes})
    themes
  rescue
    error ->
      Logger.warning("Could not load custom themes: #{Exception.message(error)}")
      []
  end

  @spec get_by_slug(String.t()) :: CustomTheme.t() | nil
  def get_by_slug(slug) when is_binary(slug), do: Repo.get_by(CustomTheme, slug: slug)

  @doc """
  Parses and stores a theme. With `replace: true` an existing row with the same
  slug is overwritten.
  """
  @spec import(String.t(), keyword()) ::
          {:ok, CustomTheme.t()}
          | {:error, :exists, Import.Result.t()}
          | {:error, [String.t()]}
          | {:error, Ecto.Changeset.t()}
  def import(css, opts \\ []) when is_binary(css) do
    with {:ok, result} <- Import.parse(css) do
      store(result, Keyword.get(opts, :replace, false))
    end
  end

  defp store(result, replace?) do
    attrs = %{
      slug: result.slug,
      label: result.label,
      scheme: scheme_string(result.scheme),
      variables: result.variables,
      base: result.base
    }

    case {Repo.get_by(CustomTheme, slug: result.slug), replace?} do
      {nil, _} -> insert(attrs)
      {existing, true} -> write(CustomTheme.changeset(existing, attrs))
      {_existing, false} -> {:error, :exists, result}
    end
  end

  defp insert(attrs) do
    if Repo.aggregate(CustomTheme, :count) >= @max_themes do
      {:error,
       [
         "This server already has #{@max_themes} custom themes, the most it can hold. " <>
           "Delete one, or replace an existing theme by importing one with the same name."
       ]}
    else
      write(CustomTheme.changeset(%CustomTheme{}, attrs))
    end
  end

  defp scheme_string(:light), do: "light"
  defp scheme_string(:dark), do: "dark"

  @spec rename(CustomTheme.t(), String.t()) ::
          {:ok, CustomTheme.t()} | {:error, Ecto.Changeset.t()}
  def rename(%CustomTheme{} = theme, label) do
    theme |> CustomTheme.changeset(%{label: label}) |> write()
  end

  @doc "Deletes a theme. A row already deleted elsewhere is an error, not a raise."
  @spec delete(CustomTheme.t()) :: {:ok, CustomTheme.t()} | {:error, Ecto.Changeset.t()}
  def delete(%CustomTheme{} = theme) do
    result = Repo.delete(theme, stale_error_field: :id, stale_error_message: "no longer exists")
    reset_cache()
    result
  end

  @doc "How many users have this theme selected in either slot."
  @spec selection_count(CustomTheme.t()) :: non_neg_integer()
  def selection_count(%CustomTheme{} = theme) do
    Map.get(selection_counts(), CustomTheme.theme_id(theme), 0)
  end

  @doc """
  Users per selected theme id, from one read of every preference row. A user
  with the same theme in both slots counts once.
  """
  @spec selection_counts() :: %{String.t() => pos_integer()}
  def selection_counts do
    from(p in UserPreference, select: p.preferences)
    |> Repo.all()
    |> Enum.flat_map(fn prefs ->
      prefs = prefs || %{}

      [prefs["light_theme"], prefs["dark_theme"]]
      |> Enum.filter(&is_binary/1)
      |> Enum.uniq()
    end)
    |> Enum.frequencies()
  end

  @doc "The theme as a daisyUI `@plugin` block that `Import.parse/1` accepts."
  @spec export(CustomTheme.t()) :: String.t()
  def export(%CustomTheme{} = theme) do
    name = String.replace(theme.label, ~s("), "'")

    declarations =
      for var <- Import.variables(), Map.has_key?(theme.variables, var) do
        "  #{var}: #{Map.fetch!(theme.variables, var)};\n"
      end

    ~s(@plugin "daisyui/theme" {\n) <>
      ~s(  name: "#{name}";\n) <>
      "  default: false;\n  prefersdark: false;\n" <>
      "  color-scheme: #{theme.scheme};\n" <>
      Enum.join(declarations) <>
      "}\n"
  end

  @doc "Drops the local cache and tells other nodes to do the same."
  @spec reset_cache() :: :ok
  def reset_cache do
    erase_cache()
    Phoenix.PubSub.broadcast(Mydia.PubSub, @topic, {:custom_themes_changed})
    :ok
  end

  @doc false
  def erase_cache do
    :persistent_term.put(@generation_key, System.unique_integer([:monotonic]))
    :persistent_term.erase(@cache_key)
    :ok
  end

  defp write(changeset) do
    # Another admin can delete the row between the lookup and this update;
    # report that as a changeset error instead of raising.
    with {:ok, theme} <-
           Repo.insert_or_update(changeset,
             stale_error_field: :slug,
             stale_error_message: "no longer exists"
           ) do
      reset_cache()
      # Warm the cache so the next page render does not pay for the query.
      _ = list()
      {:ok, theme}
    end
  end
end
