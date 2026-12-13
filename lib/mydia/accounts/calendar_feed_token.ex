defmodule Mydia.Accounts.CalendarFeedToken do
  @moduledoc """
  A user's secret iCal feed credential. See `Mydia.Accounts.CalendarFeeds`.

  Holds only the SHA-256 hex digest of the token. The plaintext exists once,
  in the return value of `CalendarFeeds.rotate/1`.
  """
  use Ecto.Schema

  @primary_key {:id, :binary_id, autogenerate: true}
  @foreign_key_type :binary_id

  @type t :: %__MODULE__{
          id: binary() | nil,
          token_hash: String.t() | nil,
          last_used_at: DateTime.t() | nil,
          user_id: binary() | nil,
          user: Mydia.Accounts.User.t() | Ecto.Association.NotLoaded.t(),
          inserted_at: DateTime.t() | nil,
          updated_at: DateTime.t() | nil
        }

  schema "calendar_feed_tokens" do
    field :token_hash, :string, redact: true
    field :last_used_at, :utc_datetime

    belongs_to :user, Mydia.Accounts.User

    timestamps(type: :utc_datetime)
  end
end
