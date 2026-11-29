defmodule Mix.Tasks.Mydia.UserSetRoleTest do
  use Mydia.DataCase, async: false

  import Mydia.AccountsFixtures

  alias Mydia.Accounts

  setup do
    previous = Mix.shell()
    Mix.shell(Mix.Shell.Process)
    on_exit(fn -> Mix.shell(previous) end)
    :ok
  end

  test "promotes a demoted account back to admin" do
    user = user_fixture(%{role: "guest"})

    Mix.Tasks.Mydia.User.run(["set-role", user.username, "admin"])

    assert_received {:mix_shell, :info, [message]}
    assert message =~ "Role set to admin"
    assert Accounts.get_user!(user.id).role == "admin"
  end

  test "refuses to demote the only admin" do
    admin = admin_user_fixture()

    catch_exit(Mix.Tasks.Mydia.User.run(["set-role", admin.username, "guest"]))

    assert_received {:mix_shell, :error, ["✗ Failed to change role:"]}
    assert Accounts.get_user!(admin.id).role == "admin"
  end

  test "rejects an unknown role" do
    user = user_fixture()

    catch_exit(Mix.Tasks.Mydia.User.run(["set-role", user.username, "owner"]))

    assert_received {:mix_shell, :error, ["✗ Invalid role: owner"]}
    assert Accounts.get_user!(user.id).role == "user"
  end
end
