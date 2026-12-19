defmodule MydiaWeb.DashboardLive.ActivityComponentsTest do
  use MydiaWeb.ConnCase, async: true
  import Phoenix.LiveViewTest

  alias Mydia.Media.Structs.CalendarEntry
  alias MydiaWeb.DashboardLive.ActivityComponents

  defp entry(id, attrs \\ []) do
    struct!(
      CalendarEntry,
      Keyword.merge(
        [
          id: id,
          type: "episode",
          air_date: ~D[2026-12-18],
          title: "The Lantern Keeper",
          season_number: 1,
          episode_number: id,
          media_item_id: 42,
          media_item_title: "Harbor of Glass",
          media_item_type: "tv_show",
          has_files: false,
          has_downloads: false,
          monitored: true,
          status: :upcoming
        ],
        attrs
      )
    )
  end

  defp render_card(episodes, opts \\ []) do
    render_component(
      &ActivityComponents.activity_card/1,
      Keyword.merge(
        [
          id: "upcoming-episodes",
          icon: "hero-calendar",
          title: "Coming Soon",
          episodes: episodes
        ],
        opts
      )
    )
    |> LazyHTML.from_fragment()
  end

  test "each entry links to its show page" do
    doc = render_card([entry(1), entry(2, media_item_id: 7)])

    hrefs =
      doc
      |> LazyHTML.query("#upcoming-episodes-list li a")
      |> Enum.map(&(&1 |> LazyHTML.attribute("href") |> List.first()))

    assert hrefs == ["/media/42", "/media/7"]
  end

  test "the list scrolls instead of growing with a full season" do
    doc = render_card(Enum.map(1..10, &entry/1))

    [class] = doc |> LazyHTML.query("#upcoming-episodes-list") |> LazyHTML.attribute("class")
    assert class =~ "max-h-80"
    assert class =~ "overflow-y-auto"
    assert doc |> LazyHTML.query("#upcoming-episodes-list li") |> Enum.count() == 10
  end

  test "file status icons only show when asked for" do
    plain = render_card([entry(1, has_files: true)])
    with_status = render_card([entry(1, has_files: true)], show_file_status: true)

    assert plain |> LazyHTML.query(".hero-check-circle") |> Enum.count() == 0
    assert with_status |> LazyHTML.query(".hero-check-circle") |> Enum.count() == 1
  end
end
