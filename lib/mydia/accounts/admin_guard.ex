defmodule Mydia.Accounts.AdminGuard do
  @moduledoc """
  Keeps at least one admin on the instance.

  First-time setup only runs while there are no users at all, so demoting the
  only admin would leave nobody able to reach the admin pages until the next
  boot. `Mydia.Accounts.update_user/2` and
  `Mydia.Accounts.update_user_role/2` write through `update/2`, which refuses
  that change with an error on `:role`.

  An instance can still end up without one: demoted before this guard
  existed, `mix mydia.delete_admin`, or a direct database edit. `restore/0`
  runs at boot and promotes the oldest local account back, and
  `mydia-cli user set-role` does the same on demand.
  """

  require Logger

  import Ecto.Query, warn: false

  alias Ecto.Changeset
  alias Mydia.Accounts
  alias Mydia.Accounts.User
  alias Mydia.Repo

  @error "is the only admin left; promote another user to admin first"

  @doc """
  Returns true when `user` is the only admin on the instance.
  """
  @spec last_admin?(User.t()) :: boolean()
  def last_admin?(%User{role: "admin", id: id}), do: not other_admin_exists?(id)
  def last_admin?(%User{}), do: false

  @doc """
  Promotes the oldest local account to admin when users exist but no admin.

  Local means it has a password, so it is usually the installer. OIDC-only
  accounts are skipped. With no admin, `Mydia.Accounts.OidcIdentity` promotes
  a *new* OIDC account on its first sign-in, but an existing one keeps its
  role, so an install whose accounts are all existing OIDC users needs
  `mydia-cli user set-role <user> admin`. No users at all is left alone,
  since first-time setup handles that.
  """
  @spec restore() :: :ok | {:promoted, User.t()} | :no_local_account | {:error, term()}
  def restore do
    cond do
      Accounts.admin_exists?() -> :ok
      not Repo.exists?(User) -> :ok
      true -> promote_oldest_local_account()
    end
  rescue
    # Runs during boot, where a raise would stop the application.
    exception ->
      Logger.error("Could not restore an admin account: #{Exception.message(exception)}")
      {:error, exception}
  end

  defp promote_oldest_local_account do
    with %User{} = user <- oldest_local_account(),
         {:ok, promoted} <- Accounts.update_user_role(user, %{role: "admin"}) do
      Logger.warning("No admin account existed; promoted #{User.label(promoted)} to admin")
      {:promoted, promoted}
    else
      nil ->
        Logger.warning(
          "No admin account exists and no local account can be promoted; " <>
            "run `mydia-cli user set-role <user> admin` to choose one"
        )

        :no_local_account

      {:error, _changeset} = error ->
        error
    end
  end

  defp oldest_local_account do
    User
    |> where([u], not is_nil(u.password_hash))
    |> order_by([u], asc: u.inserted_at, asc: u.id)
    |> limit(1)
    |> Repo.one()
  end

  @doc """
  Applies `changeset` to `user`, refusing to demote the last admin.

  Any change of role to something other than admin goes through the check,
  whatever role the `user` struct claims: a struct read before someone else
  was demoted would otherwise slip past it. The check reads the admins as
  stored, in the same transaction as the write. On PostgreSQL it locks their
  rows, in id order, so two admins demoting each other at once cannot both
  see the other as still admin. On SQLite the transaction starts immediate,
  which serializes writers the same way.
  """
  @spec update(Changeset.t(), User.t()) :: {:ok, User.t()} | {:error, Changeset.t()}
  def update(%Changeset{} = changeset, %User{} = user) do
    if demotion?(changeset) do
      Repo.transaction(fn -> guarded_update(changeset, user) end, transaction_opts())
    else
      Repo.update(changeset)
    end
  end

  defp guarded_update(changeset, user) do
    case changeset |> guard(user) |> Repo.update() do
      {:ok, updated} -> updated
      {:error, changeset} -> Repo.rollback(changeset)
    end
  end

  defp demotion?(changeset) do
    case Changeset.fetch_change(changeset, :role) do
      {:ok, role} -> role != "admin"
      :error -> false
    end
  end

  defp guard(changeset, %User{id: id}) do
    if locked_admin_ids() == [id],
      do: Changeset.add_error(changeset, :role, @error),
      else: changeset
  end

  defp locked_admin_ids do
    User
    |> where([u], u.role == "admin")
    |> order_by([u], asc: u.id)
    |> select([u], u.id)
    |> lock_on_postgres()
    |> Repo.all()
  end

  defp lock_on_postgres(query) do
    if Mydia.DB.postgres?(), do: lock(query, "FOR UPDATE"), else: query
  end

  defp transaction_opts do
    if Mydia.DB.sqlite?(), do: [mode: :immediate], else: []
  end

  defp other_admin_exists?(user_id) do
    User
    |> where([u], u.role == "admin" and u.id != ^user_id)
    |> Repo.exists?()
  end
end
