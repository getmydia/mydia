defmodule Mydia.Accounts.LastAdminTest do
  use Mydia.DataCase, async: true

  import Mydia.AccountsFixtures

  alias Mydia.Accounts

  @last_admin_error "is the only admin left; promote another user to admin first"

  describe "update_user_role/2" do
    test "refuses to demote the only admin" do
      admin = admin_user_fixture()

      assert {:error, changeset} = Accounts.update_user_role(admin, %{role: "guest"})
      assert %{role: [@last_admin_error]} = errors_on(changeset)
      assert Accounts.get_user!(admin.id).role == "admin"
    end

    test "demotes an admin while another admin remains" do
      admin = admin_user_fixture()
      _other = admin_user_fixture()

      assert {:ok, updated} = Accounts.update_user_role(admin, %{role: "user"})
      assert updated.role == "user"
    end

    test "leaves the only admin as admin when re-saving the same role" do
      admin = admin_user_fixture()

      assert {:ok, updated} = Accounts.update_user_role(admin, %{role: "admin"})
      assert updated.role == "admin"
    end

    test "checks the stored role, not a stale struct's" do
      admin = admin_user_fixture()
      stale = user_fixture()

      {:ok, _} = Accounts.update_user_role(stale, %{role: "admin"})
      {:ok, _} = Accounts.update_user_role(admin, %{role: "user"})

      # `stale` still says "user", but it is now the only admin.
      assert {:error, changeset} = Accounts.update_user_role(stale, %{role: "guest"})
      assert %{role: [@last_admin_error]} = errors_on(changeset)
      assert Accounts.get_user!(stale.id).role == "admin"
    end

    test "still changes non-admin roles when there is a single admin" do
      _admin = admin_user_fixture()
      user = user_fixture()

      assert {:ok, updated} = Accounts.update_user_role(user, %{role: "guest"})
      assert updated.role == "guest"
    end
  end

  describe "update_user/2" do
    test "refuses to demote the only admin" do
      admin = admin_user_fixture()

      assert {:error, changeset} = Accounts.update_user(admin, %{role: "readonly"})
      assert %{role: [@last_admin_error]} = errors_on(changeset)
    end

    test "updates other fields of the only admin" do
      admin = admin_user_fixture()

      assert {:ok, updated} = Accounts.update_user(admin, %{display_name: "Pat Quill"})
      assert updated.display_name == "Pat Quill"
      assert updated.role == "admin"
    end
  end

  describe "AdminGuard.restore/0" do
    alias Mydia.Accounts.AdminGuard

    defp set_inserted_at(user, seconds_ago) do
      at = DateTime.utc_now() |> DateTime.add(-seconds_ago) |> DateTime.truncate(:second)
      Repo.update!(Ecto.Changeset.change(user, inserted_at: at))
    end

    test "promotes the oldest local account when no admin exists" do
      installer = user_fixture(%{role: "guest"}) |> set_inserted_at(3600)
      newer = user_fixture(%{role: "user"})

      assert {:promoted, promoted} = AdminGuard.restore()
      assert promoted.id == installer.id
      assert Accounts.get_user!(installer.id).role == "admin"
      assert Accounts.get_user!(newer.id).role == "user"
    end

    test "skips OIDC-only accounts" do
      # The first OIDC sign-in is promoted on its own, so demote it directly.
      oidc_user_fixture() |> Ecto.Changeset.change(role: "user") |> Repo.update!()

      assert :no_local_account = AdminGuard.restore()
    end

    test "leaves an instance that has an admin alone" do
      admin_user_fixture()
      user = user_fixture(%{role: "guest"}) |> set_inserted_at(3600)

      assert :ok = AdminGuard.restore()
      assert Accounts.get_user!(user.id).role == "guest"
    end

    test "does nothing with no users, so first-time setup still runs" do
      assert :ok = AdminGuard.restore()
    end
  end

  describe "AdminGuard.last_admin?/1" do
    test "is true only for the sole admin" do
      admin = admin_user_fixture()
      user = user_fixture()

      assert Accounts.AdminGuard.last_admin?(admin)
      refute Accounts.AdminGuard.last_admin?(user)

      admin_user_fixture()
      refute Accounts.AdminGuard.last_admin?(admin)
    end
  end
end
