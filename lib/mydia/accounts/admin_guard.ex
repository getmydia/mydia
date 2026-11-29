defmodule Mydia.Accounts.AdminGuard do
  @moduledoc """
  Keeps at least one admin on the instance.

  Nothing restores an admin at boot (first-time setup only runs while there
  are no users at all), so demoting the only admin would leave nobody able to
  reach the admin pages. `Mydia.Accounts.update_user/2` and
  `Mydia.Accounts.update_user_role/2` write through `update/2`, which refuses
  that change with an error on `:role`. `mydia-cli user set-role` is the way
  back in if an instance ends up without an admin anyway.
  """

  import Ecto.Query, warn: false

  alias Ecto.Changeset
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
