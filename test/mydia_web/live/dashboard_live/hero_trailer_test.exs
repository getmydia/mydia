defmodule MydiaWeb.DashboardLive.HeroTrailerTest do
  @moduledoc """
  The hero asks for a trailer key when the pointer rests on a slide. The
  server looks the title up once, remembers the answer (including "none") and
  pushes it to the carousel hook.
  """

  use MydiaWeb.ConnCase, async: false

  import Phoenix.LiveViewTest
  import Mydia.AccountsFixtures
  import Mydia.MetadataCacheHelpers
  import MydiaWeb.AuthHelpers

  alias Mydia.Metadata.Structs.Video
  alias MydiaWeb.DashboardLive.Hero

  defp video(attrs), do: struct!(Video, Map.merge(%{site: "YouTube", key: "x"}, attrs))

  describe "Hero.pick_trailer/1" do
    test "prefers an official trailer over an unofficial one and a teaser" do
      videos = [
        video(%{key: "teaser", type: "Teaser", official: true}),
        video(%{key: "fan", type: "Trailer", official: false}),
        video(%{key: "official", type: "Trailer", official: true})
      ]

      assert Hero.pick_trailer(videos) == "official"
    end

    test "falls back to a teaser" do
      assert Hero.pick_trailer([video(%{key: "teaser", type: "Teaser"})]) == "teaser"
    end

    test "ignores anything not on YouTube" do
      assert Hero.pick_trailer([video(%{key: "v", site: "Vimeo", type: "Trailer"})]) == nil
      assert Hero.pick_trailer([]) == nil
    end
  end

  describe "hero_trailer event" do
    setup %{conn: conn} do
      id = unique_provider_id()

      item = %{
        "id" => id,
        "title" => "Lantern Harbor",
        "release_date" => "2026-03-01",
        "backdrop_path" => "/backdrop.jpg"
      }

      warm_genre_cache(:movie, [])
      warm_trending_cache(:movie, [item])
      warm_trending_cache(:tv_show, [])

      %{conn: log_in_user(conn, user_fixture()), id: id, slide: "hero-movie-slide-#{id}"}
    end

    defp hover(view, id, slide) do
      render_hook(view, "hero_trailer", %{
        "id" => to_string(id),
        "type" => "movie",
        "slide" => slide
      })
    end

    test "pushes the trailer key once the lookup finishes", ctx do
      stub_detail_videos(ctx.id, :movie, [
        %{"key" => "k1", "site" => "YouTube", "type" => "Trailer", "official" => true}
      ])

      {:ok, view, _html} = live(ctx.conn, ~p"/")
      hover(view, ctx.id, ctx.slide)
      render_async(view, 5_000)

      assert_push_event(view, "hero_trailer", %{key: "k1", slide: slide})
      assert slide == ctx.slide
    end

    test "pushes a nil key when the title has no trailer", ctx do
      stub_detail_videos(ctx.id, :movie, [])

      {:ok, view, _html} = live(ctx.conn, ~p"/")
      hover(view, ctx.id, ctx.slide)
      render_async(view, 5_000)

      assert_push_event(view, "hero_trailer", %{key: nil})
    end

    test "a second hover answers from memory without another lookup", ctx do
      # expect_once: a second relay request would fail the test.
      stub_detail_videos(ctx.id, :movie, [
        %{"key" => "k1", "site" => "YouTube", "type" => "Trailer", "official" => true}
      ])

      {:ok, view, _html} = live(ctx.conn, ~p"/")
      hover(view, ctx.id, ctx.slide)
      render_async(view, 5_000)
      assert_push_event(view, "hero_trailer", %{key: "k1"})

      hover(view, ctx.id, ctx.slide)
      assert_push_event(view, "hero_trailer", %{key: "k1"})
    end

    test "a hover while the lookup is pending starts no second lookup", ctx do
      # expect_once: a second relay request would fail the test. The delay
      # keeps the first lookup in flight while the second hover arrives.
      stub_detail_videos(
        ctx.id,
        :movie,
        [%{"key" => "k1", "site" => "YouTube", "type" => "Trailer", "official" => true}],
        delay: 300
      )

      {:ok, view, _html} = live(ctx.conn, ~p"/")
      hover(view, ctx.id, ctx.slide)
      hover(view, ctx.id, ctx.slide)
      render_async(view, 5_000)

      assert_push_event(view, "hero_trailer", %{key: "k1"})
      refute_push_event(view, "hero_trailer", %{key: "k1"}, 200)
    end

    test "ignores an id that is not trending and a malformed payload", ctx do
      {:ok, view, _html} = live(ctx.conn, ~p"/")

      hover(view, 123, "hero-movie-slide-123")
      render_hook(view, "hero_trailer", %{"id" => to_string(ctx.id), "type" => "song"})
      render_hook(view, "hero_trailer", %{})
      render_async(view, 500)

      refute_push_event(view, "hero_trailer", %{})
    end
  end
end
