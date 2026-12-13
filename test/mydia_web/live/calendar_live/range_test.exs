defmodule MydiaWeb.CalendarLive.RangeTest do
  use ExUnit.Case, async: true

  alias MydiaWeb.CalendarLive.Range, as: CalRange

  describe "agenda/2" do
    test "spans the given number of days starting at the date" do
      range = CalRange.agenda(~D[2026-12-25], 14)
      assert range == Date.range(~D[2026-12-25], ~D[2027-01-07])
      assert Enum.count(range) == 14
    end

    test "a single day range" do
      assert CalRange.agenda(~D[2026-12-25], 1) == Date.range(~D[2026-12-25], ~D[2026-12-25])
    end
  end

  describe "week/2" do
    test "monday start" do
      assert CalRange.week(~D[2026-12-13], :monday) == Date.range(~D[2026-12-07], ~D[2026-12-13])
    end

    test "sunday start" do
      assert CalRange.week(~D[2026-12-13], :sunday) == Date.range(~D[2026-12-13], ~D[2026-12-19])
    end
  end

  describe "month_grid/2" do
    test "month starting on the week start has no leading padding row" do
      grid = CalRange.month_grid(~D[2026-06-10], :monday)
      assert grid.month == {2026, 6}
      assert hd(hd(grid.weeks)) == ~D[2026-06-01]
      assert length(grid.weeks) == 5
    end

    test "28-day February starting on the week start has exactly 4 weeks" do
      grid = CalRange.month_grid(~D[2026-02-01], :sunday)
      assert length(grid.weeks) == 4
    end

    test "leap day is included" do
      grid = CalRange.month_grid(~D[2028-02-15], :monday)
      assert ~D[2028-02-29] in grid.range
    end

    test "range matches the flattened weeks" do
      grid = CalRange.month_grid(~D[2026-12-13], :monday)
      assert Enum.to_list(grid.range) == List.flatten(grid.weeks)
      assert Enum.all?(grid.weeks, &(length(&1) == 7))
    end

    test "every 2026 month and week start is whole weeks covering the month" do
      for month <- 1..12, week_start <- [:monday, :sunday] do
        first = Date.new!(2026, month, 1)
        grid = CalRange.month_grid(first, week_start)
        first_date = grid.range.first
        last_week = List.last(grid.weeks)

        assert Date.day_of_week(first_date, week_start) == 1
        assert Date.compare(first_date, first) in [:lt, :eq]
        assert Date.end_of_month(first) in last_week
        # no fully empty padding rows
        assert Enum.any?(hd(grid.weeks), &(&1.month == month))
        assert Enum.any?(last_week, &(&1.month == month))
      end
    end
  end

  describe "step/3" do
    test "month clamps the day" do
      assert CalRange.step(:month, ~D[2026-01-31], :next) == ~D[2026-02-28]
      assert CalRange.step(:month, ~D[2028-01-31], :next) == ~D[2028-02-29]
    end

    test "month crosses year" do
      assert CalRange.step(:month, ~D[2026-12-15], :next) == ~D[2027-01-15]
      assert CalRange.step(:month, ~D[2027-01-15], :prev) == ~D[2026-12-15]
    end

    test "agenda steps 14 days" do
      assert CalRange.step(:agenda, ~D[2026-12-25], :next) == ~D[2027-01-08]
      assert CalRange.step(:agenda, ~D[2027-01-08], :prev) == ~D[2026-12-25]
    end

    test "week steps 7 days" do
      assert CalRange.step(:week, ~D[2027-01-03], :prev) == ~D[2026-12-27]
      assert CalRange.step(:week, ~D[2026-12-27], :next) == ~D[2027-01-03]
    end
  end
end
