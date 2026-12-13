defmodule MydiaWeb.CalendarStatusTest do
  use ExUnit.Case, async: true

  alias MydiaWeb.CalendarStatus

  test "names every calendar status" do
    assert CalendarStatus.label(:upcoming) == "Upcoming"
    assert CalendarStatus.label(:downloading) == "Downloading"
    assert CalendarStatus.label(:downloaded) == "Downloaded"
    assert CalendarStatus.label(:missing) == "Missing"
  end

  test "follows the current locale" do
    Gettext.with_locale(MydiaWeb.Gettext, "es", fn ->
      refute CalendarStatus.label(:upcoming) == "Upcoming"
    end)
  end
end
