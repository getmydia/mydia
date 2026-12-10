defmodule MydiaWeb.DiscoverComponentsTest do
  use ExUnit.Case, async: true

  import Phoenix.LiveViewTest

  alias Mydia.Metadata.Structs.SearchResult
  alias MydiaWeb.DiscoverComponents

  defp guest, do: %{role: "guest", id: "guest-1"}

  # A real %SearchResult{}, not a bare map: Ref.from_search_result/1 (called
  # to build the card's phx-value-ref) pattern-matches the struct on purpose.
  # :tmdb is not a habit-default here -- every card in this file is a movie
  # (media_type: :movie throughout), and there is no TVDB movie catalog, so
  # :tmdb is the only correct provider for it.
  defp card(assigns_overrides) do
    item =
      %SearchResult{
        provider_id: "693134",
        provider: :tmdb,
        media_type: :movie,
        title: "Vertex Horizon",
        year: 2024,
        poster_path: "/vertex.jpg"
      }
      |> Map.merge(%{in_library: false, monitored: false, id: nil, request_status: nil})
      |> Map.merge(Map.get(assigns_overrides, :item, %{}))

    assigns =
      %{
        item: item,
        media_type: :movie,
        current_user: guest(),
        adding_ids: MapSet.new(),
        requesting_item_id: nil
      }
      |> Map.merge(Map.delete(assigns_overrides, :item))

    render_component(&DiscoverComponents.trending_card/1, assigns)
  end

  defp root_class(html) do
    html
    |> LazyHTML.from_fragment()
    |> LazyHTML.filter("div.card")
    |> LazyHTML.attribute("class")
    |> List.first()
  end

  defp figure_classes(html) do
    html
    |> LazyHTML.from_fragment()
    # LazyHTML.filter/2 only matches root nodes of the fragment; the figure
    # is nested inside the card div, so it needs query/2 to be found at all.
    |> LazyHTML.query("figure")
    |> LazyHTML.attribute("class")
  end

  defp rail(overrides) do
    item =
      %SearchResult{
        provider_id: "693134",
        provider: :tmdb,
        media_type: :movie,
        title: "Vertex Horizon",
        year: 2024,
        poster_path: "/vertex.jpg"
      }
      |> Map.merge(%{in_library: false, monitored: false, id: nil, request_status: nil})

    assigns =
      Map.merge(
        %{
          items: [item],
          media_type: :movie,
          current_user: %{role: "admin", id: "admin-1"},
          adding_ids: MapSet.new()
        },
        overrides
      )

    render_component(&DiscoverComponents.media_rail/1, assigns)
  end

  describe "rail size" do
    test "a fluid rail's cards grow with the rail's container" do
      html = rail(%{id: "fluid-rail", size: :fluid})

      assert html =~ "@[130rem]:w-60"
      assert html =~ "@container"
    end

    test "a fixed rail keeps its 144px cards" do
      html = rail(%{id: "fixed-rail"})

      assert html =~ "w-36"
      refute html =~ "@[130rem]:w-60"
    end

    test "rail_card_class/1 names each size's widths" do
      alias MydiaWeb.PosterCardComponents

      assert PosterCardComponents.rail_card_class(:fixed) == "w-36"

      assert PosterCardComponents.rail_card_class(:fluid) ==
               "w-36 @4xl:w-40 @6xl:w-44 @[100rem]:w-52 @[130rem]:w-60"
    end
  end

  describe "ignore controls" do
    defp admin, do: %{role: "admin", id: "admin-1"}

    defp query(html, selector) do
      html |> LazyHTML.from_fragment() |> LazyHTML.query(selector) |> Enum.to_list()
    end

    test "no ignore button without ignore_event" do
      html = card(%{current_user: admin()})

      assert query(html, "[id^=discover-ignore-]") == []
    end

    test "an unowned card with ignore_event renders the ignore button" do
      html = card(%{current_user: admin(), ignore_event: "ignore_title"})
      doc = LazyHTML.from_fragment(html)
      button = LazyHTML.query(doc, "#discover-ignore-tmdb-693134")

      assert LazyHTML.attribute(button, "aria-label") == ["Ignore"]
      assert LazyHTML.attribute(button, "phx-click") == ["ignore_title"]
      assert LazyHTML.attribute(button, "phx-value-ref") == ["tmdb:693134"]
      assert LazyHTML.attribute(button, "phx-value-media_type") == ["movie"]
    end

    test "the ignore button hides only on hover-capable devices, never by width" do
      html = card(%{current_user: admin(), ignore_event: "ignore_title"})

      [class] =
        html
        |> LazyHTML.from_fragment()
        |> LazyHTML.query("#discover-ignore-tmdb-693134")
        |> LazyHTML.attribute("class")

      assert class =~ "[@media(hover:hover)]:opacity-0"
      refute class =~ "md:opacity-0"
    end

    test "media_rail badges a title in ignored_keys and offers Unignore" do
      item = %SearchResult{
        provider_id: "693134",
        provider: :tmdb,
        media_type: :movie,
        title: "Vertex Horizon",
        year: 2024
      }

      html =
        render_component(&DiscoverComponents.media_rail/1, %{
          items: [Map.merge(item, %{in_library: false, monitored: false, id: nil})],
          media_type: :movie,
          current_user: admin(),
          unignore_event: "unignore_title",
          ignored_keys: MapSet.new([{:movie, {:tmdb, 693_134}}])
        })

      assert html =~ "Ignored"
      # media_rail's default id is "media-rail", which scopes the card's id.
      assert [_] = query(html, "#discover-unignore-media-rail-movie-tmdb-693134")
    end

    test "rail cards scope their ignore ids by rail, so one title in two rows stays unique" do
      item =
        %SearchResult{provider_id: "693134", provider: :tmdb, media_type: :movie, title: "Vertex"}
        |> Map.merge(%{in_library: false, monitored: false, id: nil})

      render_rail = fn id ->
        render_component(&DiscoverComponents.media_rail/1, %{
          id: id,
          items: [item],
          media_type: :movie,
          current_user: admin(),
          ignore_event: "ignore_title"
        })
      end

      assert [_] =
               query(
                 render_rail.("discover-row-a-rail"),
                 "#discover-ignore-discover-row-a-rail-movie-tmdb-693134"
               )

      assert [_] =
               query(
                 render_rail.("discover-row-b-rail"),
                 "#discover-ignore-discover-row-b-rail-movie-tmdb-693134"
               )
    end

    test "a mixed rail keeps a movie and a show with the same id distinct" do
      base = %{in_library: false, monitored: false, id: nil}

      movie =
        %SearchResult{provider_id: "777", provider: :tmdb, media_type: :movie, title: "Velvet"}
        |> Map.merge(base)

      show =
        %SearchResult{provider_id: "777", provider: :tmdb, media_type: :tv_show, title: "Quarry"}
        |> Map.merge(base)

      html =
        render_component(&DiscoverComponents.media_rail/1, %{
          id: "mixed-rail",
          items: [movie, show],
          media_type: :movie,
          current_user: admin(),
          ignore_event: "ignore_title"
        })

      ids =
        html
        |> LazyHTML.from_fragment()
        |> LazyHTML.query("[id^=discover-ignore-]")
        |> LazyHTML.attribute("id")

      assert length(ids) == 2
      assert length(Enum.uniq(ids)) == 2
    end

    test "an owned card renders no ignore button" do
      html =
        card(%{
          current_user: admin(),
          ignore_event: "ignore_title",
          item: %{in_library: true, monitored: true, id: 7}
        })

      assert query(html, "[id^=discover-ignore-]") == []
    end

    test "an ignored card shows the badge and Unignore in place of Add" do
      html =
        card(%{
          current_user: admin(),
          ignore_event: "ignore_title",
          unignore_event: "unignore_title",
          ignored: true
        })

      assert html =~ "Ignored"
      assert [_] = query(html, "#discover-unignore-tmdb-693134")
      assert query(html, "[id^=discover-ignore-]") == []
      assert query(html, ~s(button[phx-click="add_to_library"])) == []
    end
  end

  describe "guest request button" do
    test "renders a request_media button rather than a link to the search page" do
      html = card(%{})

      assert html =~ ~s(phx-click="request_media")
      assert html =~ ~s(phx-value-ref="tmdb:693134")
      assert html =~ "Request"
      refute html =~ "/request/movie?tmdb_id="
    end

    test "shows the in-flight state while the request is being submitted" do
      html = card(%{requesting_item_id: "693134"})

      assert html =~ "Requesting..."
      assert html =~ "loading-spinner"
      assert html =~ "disabled"
    end

    test "shows a disabled Requested button once a request is outstanding" do
      html = card(%{item: %{request_status: "pending"}})

      assert html =~ "Requested"
      assert html =~ "disabled"
      refute html =~ "Requesting..."
    end

    test "offers the add action instead of a request for non-guest users" do
      html = card(%{current_user: %{role: "admin", id: "admin-1"}})

      assert html =~ "Add to Library"
      refute html =~ ~s(phx-click="request_media")
    end
  end

  describe "poster loading and size" do
    # Regression: PR #461 made loading="lazy" opt-in to protect the LCP element
    # in the first grid row, but that also removed it from every card below the
    # fold, which made the Dashboard's two 20-card grids eagerly fetch roughly
    # 40 w500 posters. Lazy is the safe default; a caller that needs eager
    # loading for an above-the-fold card now opts out with loading={nil}.
    test "a bare card defaults to lazy loading and the w500 poster size" do
      html = card(%{})

      assert html =~ ~s(loading="lazy")
      assert html =~ "/w500/vertex.jpg"
    end

    test "loading={nil} opts a card out of lazy loading" do
      html = card(%{loading: nil})

      refute html =~ "loading="
      assert html =~ "/w500/vertex.jpg"
    end
  end

  # Regression for #465. The card root used to carry overflow-hidden, which
  # trapped the absolutely positioned library picker menu inside the card so
  # only its top line was visible. The poster keeps its own clipping instead.
  describe "picker containment" do
    test "the card root does not clip its children" do
      refute root_class(card(%{})) =~ "overflow-hidden"
    end

    test "the card root still draws the ring for the current title" do
      assert root_class(card(%{current: true})) =~ "ring-2"
    end

    # One case per branch of the poster cond: navigate wins first, then
    # on_select (the default), then the inert figure when both are nil.
    test "the poster clips itself in the navigate branch" do
      [class] = figure_classes(card(%{navigate: "/movies/1"}))

      assert class =~ "overflow-hidden"
      assert class =~ "rounded-t-box"
    end

    test "the poster clips itself in the on_select branch" do
      [class] = figure_classes(card(%{}))

      assert class =~ "overflow-hidden"
      assert class =~ "rounded-t-box"
    end

    test "the poster clips itself in the inert branch" do
      [class] = figure_classes(card(%{on_select: nil}))

      assert class =~ "overflow-hidden"
      assert class =~ "rounded-t-box"
    end
  end

  # The rail is a horizontal scroll container (overflow-x-auto, which makes
  # overflow-y compute to auto as well) and is one card tall. That is why the
  # old anchored dropdown was withdrawn here: it could not escape the
  # container at any placement. The picker is now a page-level dialog, which
  # the container cannot clip, so rail cards can target a chosen library
  # again. See #465.
  describe "media_rail configure caret" do
    # The caret no longer gates on `libraries` at all: it opens the merged
    # configure dialog directly, so it renders unconditionally. `libraries`
    # is not even an attr on media_rail/1 or trending_card/1 anymore.
    test "a rail card offers the caret" do
      html = rail(%{})

      assert html =~ "Add to Library"
      assert html =~ "add-config-caret"
    end
  end

  describe "card add button" do
    test "shows the short label while keeping the full accessible name" do
      html = card(%{current_user: %{role: "admin", id: "admin-1"}})

      button =
        html
        |> LazyHTML.from_fragment()
        |> LazyHTML.query(~s(button[phx-click="add_to_library"]))

      # Guard the cardinality first: LazyHTML.attribute/2 silently drops any
      # matched node that lacks the attribute, so a spurious second button
      # missing aria-label would still produce a single-element list below
      # and pass the assertion undetected.
      assert Enum.count(button) == 1
      assert LazyHTML.attribute(button, "aria-label") == ["Add to Library"]
      assert LazyHTML.attribute(button, "title") == ["Add to Library"]

      # The visible label is what wraps at 144px, so assert on rendered text
      # rather than on the raw HTML, which still contains the long string in
      # the aria-label.
      assert button |> LazyHTML.text() |> String.trim() == "Add"
    end

    # Regression: the existing media_rail tests above only assert
    # `html =~ "Add to Library"`, which now passes via the aria-label/title
    # attributes rather than the visible label, so nothing actually verified
    # what a rail card renders on screen. The rail's w-36 (144px) card is the
    # worst-affected case for the wrap, so it gets the same rendered-text
    # assertion as the grid card above.
    test "a rail card shows the short label while keeping the full accessible name" do
      html = rail(%{})

      button =
        html
        |> LazyHTML.from_fragment()
        |> LazyHTML.query(~s(button[phx-click="add_to_library"]))

      assert Enum.count(button) == 1
      assert LazyHTML.attribute(button, "aria-label") == ["Add to Library"]
      assert LazyHTML.attribute(button, "title") == ["Add to Library"]
      assert button |> LazyHTML.text() |> String.trim() == "Add"
    end
  end

  describe "load_more_sentinel/1" do
    defp sentinel(overrides) do
      assigns =
        Map.merge(%{id: "x", has_more: true, loading_more: false, error?: false}, overrides)

      render_component(&DiscoverComponents.load_more_sentinel/1, assigns)
      |> LazyHTML.from_fragment()
    end

    test "has more and idle arms the hook" do
      doc = sentinel(%{})
      hook = LazyHTML.query(doc, "#x")

      assert LazyHTML.attribute(hook, "phx-hook") == ["LoadMoreSentinel"]
      assert LazyHTML.attribute(hook, "data-has-more") == ["true"]
      assert LazyHTML.attribute(hook, "data-event") == ["load_more"]
      refute Enum.empty?(LazyHTML.query(doc, ".loading-spinner"))
      assert Enum.empty?(LazyHTML.query(doc, "#x-error"))
    end

    test "a page in flight disarms the hook" do
      assert sentinel(%{loading_more: true})
             |> LazyHTML.query("#x")
             |> LazyHTML.attribute("data-has-more") == ["false"]
    end

    test "a failed page disarms the hook and offers Retry" do
      doc = sentinel(%{error?: true})

      assert doc |> LazyHTML.query("#x") |> LazyHTML.attribute("data-has-more") == ["false"]
      assert doc |> LazyHTML.query("#x-retry") |> LazyHTML.attribute("phx-click") == ["load_more"]
    end

    test "a custom event is carried on the hook and Retry" do
      doc = sentinel(%{error?: true, event: "more_people"})

      assert doc |> LazyHTML.query("#x") |> LazyHTML.attribute("data-event") == ["more_people"]

      assert doc |> LazyHTML.query("#x-retry") |> LazyHTML.attribute("phx-click") ==
               ["more_people"]
    end
  end
end
