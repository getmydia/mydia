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
  import Phoenix.LiveView, only: [push_event: 3, start_async: 3]

  alias Mydia.Metadata
  alias Mydia.Metadata.Ref
  alias Mydia.Metadata.Structs.Video
  alias MydiaWeb.Live.Helpers.MediaAddHelpers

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
  `items` without the titles the hero already shows, for a trending rail.
  A pure function of the list and the layout, so the template can call it
  with both assigns and stay change-tracked.
  """
  def rail_items(items, home_widgets) do
    if :hero in (home_widgets || []) do
      shown = slide_ids(items)
      Enum.reject(items, &MapSet.member?(shown, to_string(&1.provider_id)))
    else
      items
    end
  end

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
  Starts loading the genre names for `media_type`; `store_genres/3` puts them
  in `:hero_genres`. They are only needed when the hero shows a slide of that
  type, so a Home without the hero, or a list with no backdrops, costs no
  lookup. The lookup runs outside the LiveView because a cold cache means a
  relay call, and the slides render fine without genres meanwhile.
  """
  def put_genres(socket, media_type, items) do
    if :hero in (socket.assigns[:home_widgets] || []) and slides(items) != [] do
      start_async(socket, {:hero_genres, media_type}, fn -> genre_names(media_type) end)
    else
      socket
    end
  end

  @doc "Routes the hero's `start_async` results from the LiveView."
  def handle_async({:hero_trailer, media_type, id}, result, socket),
    do: put_trailer(socket, {media_type, id}, result)

  def handle_async({:hero_genres, media_type}, result, socket),
    do: store_genres(socket, media_type, result)

  @doc "Stores a finished genre lookup. A crashed one leaves the slides without genres."
  def store_genres(socket, media_type, {:ok, names}) do
    genres = socket.assigns[:hero_genres] || %{movie: %{}, tv_show: %{}}
    assign(socket, :hero_genres, Map.put(genres, media_type, names))
  end

  def store_genres(socket, _media_type, _result), do: socket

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

  @doc """
  The YouTube key of the trailer to play: an official trailer, else any
  trailer, else a teaser. Nil when there is none.
  """
  def pick_trailer(videos) do
    youtube = Video.youtube_videos(videos)

    video =
      Enum.find(youtube, &(&1.type == "Trailer" and &1.official == true)) ||
        Enum.find(youtube, &(&1.type == "Trailer")) ||
        Enum.find(youtube, &(&1.type == "Teaser"))

    video && video.key
  end

  @doc """
  Handles the hook's `hero_trailer` event. Only titles currently in the
  trending list for that type are looked up, each at most once per mount; the
  answer, including "no trailer", is kept in `:trailer_keys`.
  """
  def request_trailer(socket, %{"id" => id, "type" => type, "slide" => slide})
      when is_binary(id) and is_binary(slide) do
    with {:ok, media_type} <- media_type(type),
         %{} = item <- trending_item(socket, media_type, id) do
      send_trailer(socket, item, media_type, id, slide)
    else
      _ -> socket
    end
  end

  def request_trailer(socket, _params), do: socket

  # A lookup in flight is marked :pending, so hovering the slide again
  # before it answers waits for that answer instead of starting another.
  defp send_trailer(socket, item, media_type, id, slide) do
    keys = socket.assigns[:trailer_keys] || %{}

    case Map.fetch(keys, {media_type, id}) do
      {:ok, :pending} ->
        socket

      {:ok, key} ->
        push_event(socket, "hero_trailer", %{slide: slide, key: key})

      :error ->
        socket
        |> assign(:trailer_keys, Map.put(keys, {media_type, id}, :pending))
        |> start_async({:hero_trailer, media_type, id}, fn ->
          {slide, lookup_trailer(item, media_type)}
        end)
    end
  end

  @doc """
  Stores a finished lookup and pushes it to the hook. A crashed lookup counts
  as "no trailer" so the hook stops waiting.
  """
  def put_trailer(socket, {media_type, id}, result) do
    {slide, key} =
      case result do
        {:ok, {slide, key}} -> {slide, key}
        _ -> {slide_id(media_type, id), nil}
      end

    keys = socket.assigns[:trailer_keys] || %{}

    socket
    |> assign(:trailer_keys, Map.put(keys, {media_type, id}, key))
    |> push_event("hero_trailer", %{slide: slide, key: key})
  end

  defp lookup_trailer(item, media_type) do
    case MediaAddHelpers.fetch_detail_metadata(Ref.from_search_result(item), media_type) do
      {:ok, metadata} -> pick_trailer(Map.get(metadata, :videos))
      _ -> nil
    end
  end

  defp media_type("movie"), do: {:ok, :movie}
  defp media_type("tv_show"), do: {:ok, :tv_show}
  defp media_type(_), do: :error

  defp trending_item(socket, :movie, id), do: find_item(socket.assigns[:trending_movies], id)
  defp trending_item(socket, :tv_show, id), do: find_item(socket.assigns[:trending_tv], id)

  defp find_item(items, id) when is_list(items),
    do: Enum.find(items, &(to_string(&1.provider_id) == id))

  defp find_item(_, _), do: nil

  defp slide_id(:movie, id), do: "hero-movie-slide-#{id}"
  defp slide_id(:tv_show, id), do: "hero-tv-slide-#{id}"
end
