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
  accounts are skipped: with no admin, the next OIDC sign-in is promoted
  already (`Mydia.Accounts.OidcIdentity`). No users at all is left alone,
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
        Logger.warning("No admin account exists and no local account can be promoted")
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

  A demotion checks for another admin and writes in one transaction, so two
  admins demoting each other at once cannot both pass the check on SQLite,
  where the transaction serializes writers.
  """
  @spec update(Changeset.t(), User.t()) :: {:ok, User.t()} | {:error, Changeset.t()}
  def update(%Changeset{} = changeset, %User{} = user) do
    if demotes_admin?(changeset, user) do
      Repo.transaction(fn -> guarded_update(changeset, user) end)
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

  defp demotes_admin?(changeset, %User{role: "admin"}) do
    case Changeset.fetch_change(changeset, :role) do
      {:ok, role} -> role != "admin"
      :error -> false
    end
  end

  defp demotes_admin?(_changeset, _user), do: false

  defp guard(changeset, %User{id: id}) do
    if other_admin_exists?(id),
      do: changeset,
      else: Changeset.add_error(changeset, :role, @error)
  end

  defp other_admin_exists?(user_id) do
    User
    |> where([u], u.role == "admin" and u.id != ^user_id)
    |> Repo.exists?()
  end
end
