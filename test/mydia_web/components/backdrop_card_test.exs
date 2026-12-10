defmodule MydiaWeb.BackdropCardComponentsTest do
  use ExUnit.Case, async: true

  import Phoenix.LiveViewTest

  alias Mydia.Metadata.Structs.SearchResult
  alias MydiaWeb.BackdropCardComponents
  alias MydiaWeb.DiscoverComponents

  defp item(overrides) do
    %SearchResult{
      provider_id: "900000101",
      provider: :tmdb,
      media_type: :movie,
      title: "Lantern Harbor",
      year: 2026,
      poster_path: "/poster.jpg",
      backdrop_path: "/backdrop.jpg",
      vote_average: 7.4
    }
    |> Map.merge(%{in_library: false, monitored: false, id: nil, request_status: nil})
    |> Map.merge(overrides)
  end

  defp render_card(item) do
    render_component(&BackdropCardComponents.backdrop_card/1,
      item: item,
      media_type: :movie,
      current_user: %{role: "user", id: "user-1"},
      adding_ids: MapSet.new()
    )
    |> LazyHTML.from_fragment()
  end

  test "shows the backdrop at w780 with the rating" do
    doc = render_card(item(%{}))

    [src] = doc |> LazyHTML.query("figure img") |> LazyHTML.attribute("src")
    assert src =~ "w780"
    assert src =~ "/backdrop.jpg"
    assert doc |> LazyHTML.query("[data-role=backdrop-rating]") |> LazyHTML.text() =~ "7.4"
    assert LazyHTML.text(doc) =~ "Lantern Harbor"
  end

  test "falls back to the poster over a blurred copy of itself" do
    doc = render_card(item(%{backdrop_path: nil}))

    srcs = doc |> LazyHTML.query("figure img") |> LazyHTML.attribute("src")
    assert length(srcs) == 2
    assert Enum.all?(srcs, &(&1 =~ "/poster.jpg"))
    refute doc |> LazyHTML.query("figure img[class*=blur-]") |> Enum.empty?()
    assert LazyHTML.text(doc) =~ "Lantern Harbor"
  end

  test "has no rating badge without a rating" do
    doc = render_card(item(%{vote_average: nil}))
    assert doc |> LazyHTML.query("[data-role=backdrop-rating]") |> Enum.empty?()
  end

  test "media_rail draws landscape cards for the backdrop variant" do
    doc =
      render_component(&DiscoverComponents.media_rail/1,
        id: "rail",
        items: [item(%{})],
        media_type: :movie,
        current_user: %{role: "user", id: "user-1"},
        variant: :backdrop,
        size: :fluid
      )
      |> LazyHTML.from_fragment()

    [class] = doc |> LazyHTML.query("#rail-item-900000101") |> LazyHTML.attribute("class")
    assert class =~ "w-72"
    assert class =~ "@[130rem]:w-[26rem]"
    refute doc |> LazyHTML.query("#rail-item-900000101 [data-backdrop-card]") |> Enum.empty?()
  end
end
