defmodule MydiaWeb.CalendarStatus do
  @moduledoc """
  Translated names for a calendar entry's `status`
  (`Mydia.Media.Structs.CalendarEntry`).

  Shared by the calendar LiveView components and the iCal encoder, so the
  feed does not depend on a LiveView module.
  """

  use Gettext, backend: MydiaWeb.Gettext

  @type status :: :upcoming | :downloading | :downloaded | :missing

  @doc "Translated status name."
  @spec label(status()) :: String.t()
  def label(:upcoming), do: gettext("Upcoming")
  def label(:downloading), do: pgettext("download", "Downloading")
  def label(:downloaded), do: pgettext("download", "Downloaded")
  def label(:missing), do: pgettext("download", "Missing")
end
