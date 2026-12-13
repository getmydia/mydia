defmodule Mydia.Accounts.CalendarFeedsTest do
  use Mydia.DataCase, async: true

  import Ecto.Query
  import Mydia.AccountsFixtures

  alias Mydia.Accounts.{CalendarFeeds, CalendarFeedToken}
  alias Mydia.Repo

  setup do
    %{user: user_fixture()}
  end

  test "rotate then verify returns the user", %{user: user} do
    assert {:ok, token} = CalendarFeeds.rotate(user)
    assert is_binary(token)
    assert {:ok, verified} = CalendarFeeds.verify(token)
    assert verified.id == user.id
    assert CalendarFeeds.enabled?(user)
  end

  test "the token is 32 random bytes, url-safe base64 without padding", %{user: user} do
    {:ok, token} = CalendarFeeds.rotate(user)
    assert {:ok, bytes} = Base.url_decode64(token, padding: false)
    assert byte_size(bytes) == 32
  end

  test "only the SHA-256 digest is stored, never the plaintext", %{user: user} do
    {:ok, token} = CalendarFeeds.rotate(user)
    row = Repo.get_by!(CalendarFeedToken, user_id: user.id)

    assert row.token_hash == :crypto.hash(:sha256, token) |> Base.encode16(case: :lower)
    refute row.token_hash == token
  end

  test "a second rotate invalidates the first token and keeps one row", %{user: user} do
    {:ok, first} = CalendarFeeds.rotate(user)
    {:ok, second} = CalendarFeeds.rotate(user)

    refute first == second
    assert CalendarFeeds.verify(first) == :error
    assert {:ok, _} = CalendarFeeds.verify(second)

    count =
      Repo.aggregate(from(t in CalendarFeedToken, where: t.user_id == ^user.id), :count)

    assert count == 1
  end

  describe "create/1" do
    test "issues a working token when the user has none", %{user: user} do
      assert {:ok, token} = CalendarFeeds.create(user)
      assert {:ok, verified} = CalendarFeeds.verify(token)
      assert verified.id == user.id
    end

    test "refuses to replace an existing token", %{user: user} do
      {:ok, existing} = CalendarFeeds.rotate(user)

      assert CalendarFeeds.create(user) == {:error, :exists}
      assert {:ok, _} = CalendarFeeds.verify(existing)

      count =
        Repo.aggregate(from(t in CalendarFeedToken, where: t.user_id == ^user.id), :count)

      assert count == 1
    end

    test "only the first of two creates gets a token, and it stays valid", %{user: user} do
      assert {:ok, first} = CalendarFeeds.create(user)
      assert CalendarFeeds.create(user) == {:error, :exists}
      assert {:ok, _} = CalendarFeeds.verify(first)
    end

    test "works again after the feed is revoked", %{user: user} do
      {:ok, old} = CalendarFeeds.create(user)
      :ok = CalendarFeeds.revoke(user)

      assert {:ok, new} = CalendarFeeds.create(user)
      assert CalendarFeeds.verify(old) == :error
      assert {:ok, _} = CalendarFeeds.verify(new)
    end
  end

  test "revoke disables the feed", %{user: user} do
    {:ok, token} = CalendarFeeds.rotate(user)
    assert CalendarFeeds.revoke(user) == :ok
    assert CalendarFeeds.verify(token) == :error
    refute CalendarFeeds.enabled?(user)
  end

  test "revoke without a token is :ok", %{user: user} do
    assert CalendarFeeds.revoke(user) == :ok
    refute CalendarFeeds.enabled?(user)
  end

  test "verify rejects garbage and non-binaries" do
    assert CalendarFeeds.verify("garbage") == :error
    assert CalendarFeeds.verify("") == :error
    assert CalendarFeeds.verify(nil) == :error
  end

  test "verify sets last_used_at when nil and leaves a recent one alone", %{user: user} do
    {:ok, token} = CalendarFeeds.rotate(user)
    assert Repo.get_by!(CalendarFeedToken, user_id: user.id).last_used_at == nil

    {:ok, _} = CalendarFeeds.verify(token)
    stamped = Repo.get_by!(CalendarFeedToken, user_id: user.id).last_used_at
    assert %DateTime{} = stamped

    recent = DateTime.add(stamped, -60, :second)

    Repo.update_all(from(t in CalendarFeedToken, where: t.user_id == ^user.id),
      set: [last_used_at: recent]
    )

    {:ok, _} = CalendarFeeds.verify(token)
    assert Repo.get_by!(CalendarFeedToken, user_id: user.id).last_used_at == recent
  end

  test "verify refreshes last_used_at older than an hour", %{user: user} do
    {:ok, token} = CalendarFeeds.rotate(user)
    old = DateTime.utc_now() |> DateTime.add(-2, :hour) |> DateTime.truncate(:second)

    Repo.update_all(from(t in CalendarFeedToken, where: t.user_id == ^user.id),
      set: [last_used_at: old]
    )

    {:ok, _} = CalendarFeeds.verify(token)
    refreshed = Repo.get_by!(CalendarFeedToken, user_id: user.id).last_used_at
    assert DateTime.compare(refreshed, old) == :gt
  end

  test "deleting the user deletes the token", %{user: user} do
    {:ok, token} = CalendarFeeds.rotate(user)
    Repo.delete!(user)
    assert CalendarFeeds.verify(token) == :error
  end
end
