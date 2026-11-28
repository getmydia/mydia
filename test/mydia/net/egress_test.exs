defmodule Mydia.Net.EgressTest do
  use ExUnit.Case, async: true

  alias Mydia.Net.Egress

  test "an untagged request is :other" do
    assert Egress.category(Req.new(url: "https://idx.example/")) == :other
  end

  test "tag/2 stores each category under the private :mydia_egress key" do
    for category <- [:indexers, :metadata, :other, :direct] do
      request = Req.new(url: "https://idx.example/") |> Egress.tag(category)
      assert Egress.category(request) == category
      assert request.private.mydia_egress == category
    end
  end

  test "tag/2 refuses an unknown category" do
    # Read at runtime so the type checker does not flag the deliberate mistake.
    unknown = Process.get(:egress_test_unknown_category, :torrents)
    assert_raise FunctionClauseError, fn -> Egress.tag(Req.new(), unknown) end
  end

  test "new/2 builds a tagged request and leaves the global adapter in place" do
    request = Egress.new(:metadata, url: "https://meta.example/", retry: false)

    assert Egress.category(request) == :metadata
    assert request.url == URI.parse("https://meta.example/")
    assert request.options.retry == false
    assert request.adapter == Req.new().adapter
  end
end
