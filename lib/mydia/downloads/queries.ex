defmodule Mydia.Downloads.Queries do
  @moduledoc """
  Composable SQL predicates over `Mydia.Downloads.Download`.

  These are pure query fragments, safe to nest under `exists/1` with
  `parent_as/1`. `Mydia.Downloads.History`'s `:active` filter cannot be used
  that way: it classifies rows in Elixir from live download client polling.
  """

  import Ecto.Query, warn: false

  @doc """
  Downloads that are still in flight: neither imported, errored, terminally
  failed to import, queued for removal, nor gone from the client.

  A completed download that has not been imported yet is still in flight,
  because nothing has landed in the library. So is one whose import failed but
  has a retry scheduled: `MediaImport.Failure.handle_import_failure/4` sets
  `import_failed_at` on the first transient failure and clears
  `import_next_retry_at` only when it gives up, the same distinction
  `Mydia.Downloads.Download.occupying/1` draws.
  """
  @spec in_flight(Ecto.Queryable.t()) :: Ecto.Query.t()
  def in_flight(query) do
    from(d in query,
      where:
        is_nil(d.imported_at) and is_nil(d.error_message) and
          (is_nil(d.import_failed_at) or not is_nil(d.import_next_retry_at)) and
          is_nil(d.removal_requested_at) and is_nil(d.client_removed_at)
    )
  end
end
