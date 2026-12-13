defmodule Mydia.Accounts.CalendarFeeds do
  @moduledoc """
  Per-user secret tokens for the iCal feed at `/calendar/feed/:token`.

  The feed URL gets pasted into Google or Apple Calendar, which poll it with no
  session, so the token in the path is the whole credential. It is deliberately
  not an API key: `MydiaWeb.Plugs.ApiAuth` accepts any API key across all of
  `/api/v1`, while this token grants the feed and nothing else, and no other
  route or plug looks it up.

  The token is 32 random bytes, so a plain SHA-256 digest is enough to keep a
  database leak from yielding working URLs, and unlike a salted password hash
  it can be looked up through a unique index. Each user has at most one token;
  rotating replaces it, which revokes the old URL.
  """

  import Ecto.Query, warn: false

  alias Mydia.Accounts.{CalendarFeedToken, User}
  alias Mydia.Repo

  @token_bytes 32
  # A valid token is 43 characters; anything far longer is not worth hashing.
  @max_token_length 128
  @touch_interval_seconds 3600

  @doc """
  Issues a token for `user` only if they have none, and returns the plaintext.

  Two tabs can both show Generate and submit it at once. The insert is a single
  create-if-absent statement on the unique `user_id`, so exactly one caller
  creates the row and gets `{:ok, token}`; every other caller gets
  `{:error, :exists}` and the first caller's token stays valid. `insert_all`
  is used because its row count says whether a row was written on both SQLite
  and PostgreSQL, where `insert/2` with `on_conflict: :nothing` returns a
  struct either way.
  """
  @spec create(User.t()) :: {:ok, String.t()} | {:error, :exists}
  def create(%User{id: user_id}) do
    token = new_token()
    now = DateTime.utc_now() |> DateTime.truncate(:second)

    row = %{
      id: Ecto.UUID.generate(),
      user_id: user_id,
      token_hash: digest(token),
      inserted_at: now,
      updated_at: now
    }

    case Repo.insert_all(CalendarFeedToken, [row],
           on_conflict: :nothing,
           conflict_target: :user_id
         ) do
      {1, _} -> {:ok, token}
      {0, _} -> {:error, :exists}
    end
  end

  @doc """
  Issues a new token for `user`, replacing any existing one, and returns the
  plaintext. This is the only time the plaintext is available.
  """
  @spec rotate(User.t()) :: {:ok, String.t()}
  def rotate(%User{id: user_id}) do
    token = new_token()
    digest = digest(token)
    now = DateTime.utc_now() |> DateTime.truncate(:second)

    {:ok, _} =
      Repo.insert(
        %CalendarFeedToken{user_id: user_id, token_hash: digest},
        on_conflict: [set: [token_hash: digest, last_used_at: nil, updated_at: now]],
        conflict_target: :user_id
      )

    {:ok, token}
  end

  @doc "Deletes `user`'s token, so the feed URL stops working."
  @spec revoke(User.t()) :: :ok
  def revoke(%User{id: user_id}) do
    Repo.delete_all(from(t in CalendarFeedToken, where: t.user_id == ^user_id))
    :ok
  end

  @doc "Whether `user` currently has a feed token."
  @spec enabled?(User.t()) :: boolean()
  def enabled?(%User{id: user_id}) do
    Repo.exists?(from(t in CalendarFeedToken, where: t.user_id == ^user_id))
  end

  @doc """
  Returns the user owning `token`, or `:error`. Records `last_used_at` at most
  once an hour, so a calendar app polling every few minutes does not write on
  every request.
  """
  @spec verify(term()) :: {:ok, User.t()} | :error
  def verify(token) when is_binary(token) and byte_size(token) in 1..@max_token_length do
    digest = digest(token)

    query =
      from(t in CalendarFeedToken,
        where: t.token_hash == ^digest,
        preload: [:user]
      )

    with %CalendarFeedToken{} = row <- Repo.one(query),
         true <- Plug.Crypto.secure_compare(row.token_hash, digest),
         %User{} = user <- row.user do
      touch(row)
      {:ok, user}
    else
      _ -> :error
    end
  end

  def verify(_token), do: :error

  # Matches on the verified digest as well as the id: `rotate/1` keeps the row
  # and swaps its hash, so a verify that read the old token just before a
  # rotation must not stamp `last_used_at` on the replacement.
  defp touch(%CalendarFeedToken{id: id, token_hash: digest, last_used_at: last_used_at}) do
    now = DateTime.utc_now() |> DateTime.truncate(:second)

    if is_nil(last_used_at) or
         DateTime.diff(now, last_used_at, :second) > @touch_interval_seconds do
      Repo.update_all(
        from(t in CalendarFeedToken, where: t.id == ^id and t.token_hash == ^digest),
        set: [last_used_at: now]
      )
    end

    :ok
  end

  defp new_token,
    do: @token_bytes |> :crypto.strong_rand_bytes() |> Base.url_encode64(padding: false)

  defp digest(token), do: :crypto.hash(:sha256, token) |> Base.encode16(case: :lower)
end
