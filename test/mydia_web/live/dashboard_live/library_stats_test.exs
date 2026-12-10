defmodule MydiaWeb.DashboardLive.LibraryStatsTest do
  use Mydia.DataCase, async: true

  import Mydia.DownloadsFixtures

  alias MydiaWeb.DashboardLive.LibraryStats

  defp socket do
    %Phoenix.LiveView.Socket{assigns: %{__changed__: %{}, download_refresh_ref: nil}}
  end

  test "reloading while a download is active keeps a single refresh timer" do
    download_fixture(%{})

    first = LibraryStats.refresh_downloads(socket())
    first_ref = first.assigns.download_refresh_ref
    assert is_reference(first_ref)

    # Reset in Edit Home reloads the stats while the first timer is pending.
    second = LibraryStats.refresh_downloads(first)

    assert Process.read_timer(first_ref) == false
    assert is_integer(Process.read_timer(second.assigns.download_refresh_ref))
    Process.cancel_timer(second.assigns.download_refresh_ref)
  end
end
