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
