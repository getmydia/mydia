defmodule Mydia.Repo.Migrations.CreateCalendarFeedTokens do
  use Ecto.Migration

  # One secret iCal feed URL per user. Only the SHA-256 hex digest of the token
  # is stored; the unique index on it is what `CalendarFeeds.verify/1` looks up.
  def change do
    create table(:calendar_feed_tokens, primary_key: false) do
      add :id, :binary_id, primary_key: true
      add :user_id, references(:users, type: :binary_id, on_delete: :delete_all), null: false
      add :token_hash, :text, null: false
      add :last_used_at, :utc_datetime

      timestamps(type: :utc_datetime)
    end

    create unique_index(:calendar_feed_tokens, [:user_id])
    create unique_index(:calendar_feed_tokens, [:token_hash])
  end
end
