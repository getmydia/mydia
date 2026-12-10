defmodule MydiaWeb.DashboardLive.Hero do
  @moduledoc """
  Server-side helpers for the trending hero on Home.

  The hero draws from the same trending lists the rails fetch, so it adds no
  request of its own beyond the genre list (cached for a day). Both the hero
  and the trending rails ask for those lists through `request_trending/2`,
  which sends the load message at most once per mount whichever widget asks
  first.
  """

  import Phoenix.Component, only: [assign: 3]

  alias Mydia.Metadata

  @slide_limit 5
  @genres_per_slide 2

  @doc """
  The first #{@slide_limit} items that carry a backdrop, in trending order.
  """
  def slides(items) when is_list(items) do
    items
    |> Enum.filter(&backdrop?/1)
    |> Enum.take(@slide_limit)
  end

  def slides(_), do: []

  defp backdrop?(%{backdrop_path: path}) when is_binary(path) and path != "", do: true
  defp backdrop?(_), do: false

  @doc """
  Sends `:load_trending_movies` or `:load_trending_tv` to the LiveView unless
  this mount already asked for that list, and marks the list as loading.
  """
  def request_trending(socket, media_type) when media_type in [:movie, :tv_show] do
    requested = socket.assigns[:trending_requested] || MapSet.new()

    if MapSet.member?(requested, media_type) do
      socket
    else
      {message, loading_key} = load_message(media_type)
      send(self(), message)

      socket
      |> assign(:trending_requested, MapSet.put(requested, media_type))
      |> assign(loading_key, true)
    end
  end

  defp load_message(:movie), do: {:load_trending_movies, :trending_movies_loading}
  defp load_message(:tv_show), do: {:load_trending_tv, :trending_tv_loading}

  @doc """
  Provider ids (as strings) of the items the hero is showing, so the trending
  rails can skip them. Empty when the hero is not on this user's Home.
  """
  def hero_ids(assigns) do
    if :hero in (assigns[:home_widgets] || []) do
      %{
        movie: slide_ids(assigns[:trending_movies]),
        tv_show: slide_ids(assigns[:trending_tv])
      }
    else
      %{movie: MapSet.new(), tv_show: MapSet.new()}
    end
  end

  defp slide_ids(items), do: items |> slides() |> MapSet.new(&to_string(&1.provider_id))

  @doc """
  A `%{genre_id => name}` map for `media_type`. A failed lookup gives an empty
  map, and the slides then show no genres.
  """
  def genre_names(media_type) do
    case Metadata.genres(media_type) do
      {:ok, genres} when is_list(genres) -> Map.new(genres, &{&1.id, &1.name})
      _ -> %{}
    end
  end

  @doc """
  Up to #{@genres_per_slide} genre names for `item`, skipping ids the map does
  not know.
  """
  def genres_for(item, names) do
    item
    |> Map.get(:genre_ids, [])
    |> List.wrap()
    |> Enum.flat_map(fn id ->
      case Map.fetch(names, id) do
        {:ok, name} -> [name]
        :error -> []
      end
    end)
    |> Enum.take(@genres_per_slide)
  end
end
