# Generates the Elixir-side golden orders for the `library` slice's
# `movies`/`tvShows` RANDOM sort (crates/features/library/tests/fixtures/random_sort.json),
# by running the real `MediaSort.sort/3` over fixed item ids.
#
# Run from the Elixir checkout (tracked commit 870a9ecb0), test config:
#
#   cd ../mydia && PATH=$PWD/.devenv/profile/bin:$PATH MIX_ENV=test mix run --no-start <abs>/parity/elixir/gen-sort-fixtures.exs
#
# `phash2` is a pure function of the id and the seed, so the output does
# not depend on the database.

defmodule GenSortFixtures do
  alias MydiaWeb.Schema.Resolvers.MediaSort

  @fixture_out Path.expand("../../crates/features/library/tests/fixtures/random_sort.json", __DIR__)

  # 12 fixed ids: the first 12 of `00000000-0000-4000-8000-0000000000NN`.
  def ids do
    for n <- 1..12 do
      "00000000-0000-4000-8000-" <> String.pad_leading(Integer.to_string(n), 12, "0")
    end
  end

  def order(seed) do
    sort = if seed, do: %{field: :random, direction: :asc, seed: seed}, else: %{field: :random, direction: :asc}

    ids()
    |> Enum.map(&%{id: &1})
    |> MediaSort.sort(sort, %{})
    |> Enum.map(& &1.id)
  end

  def run do
    cases =
      for seed <- [nil, 0, 7, 42, 2_147_483_647, -3] do
        %{seed: seed, order: order(seed)}
      end

    File.write!(@fixture_out, Jason.encode!(%{ids: ids(), cases: cases}, pretty: true) <> "\n")
    IO.puts("wrote #{@fixture_out}")
  end
end

GenSortFixtures.run()
