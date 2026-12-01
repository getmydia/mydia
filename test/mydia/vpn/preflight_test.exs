defmodule Mydia.Vpn.PreflightTest do
  use ExUnit.Case, async: true

  alias Mydia.Vpn.Preflight

  @moduletag :tmp_dir

  test "parses the seven keys", %{tmp_dir: dir} do
    File.write!(
      Path.join(dir, "preflight"),
      "net_admin=ok\ntun=missing\nsys_admin=missing\npasta=ok\nvpn_exec=missing\n" <>
        "mydia_uid=missing\nsrc_valid_mark=missing\n"
    )

    assert {:ok,
            %{
              net_admin: :ok,
              tun: :missing,
              sys_admin: :missing,
              pasta: :ok,
              vpn_exec: :missing,
              mydia_uid: :missing,
              src_valid_mark: :missing
            } = map} = Preflight.read(dir)

    refute Map.has_key?(map, :split_group)
  end

  test "an absent file is :absent", %{tmp_dir: dir} do
    assert :absent = Preflight.read(dir)
  end

  test "a file that exists but cannot be read is an error, not :absent", %{tmp_dir: dir} do
    File.mkdir!(Path.join(dir, "preflight"))
    assert {:error, :eisdir} = Preflight.read(dir)
  end

  test "blocking reasons" do
    ok = %{
      net_admin: :ok,
      tun: :ok,
      sys_admin: :ok,
      pasta: :ok,
      vpn_exec: :ok,
      mydia_uid: :ok,
      src_valid_mark: :ok
    }

    assert nil == Preflight.blocking_reason(ok)
    assert :missing_net_admin == Preflight.blocking_reason(%{ok | net_admin: :missing})
    assert :missing_tun == Preflight.blocking_reason(%{ok | tun: :missing})
    assert :missing_sys_admin == Preflight.blocking_reason(%{ok | sys_admin: :missing})
    assert :missing_pasta == Preflight.blocking_reason(%{ok | pasta: :missing})
    assert :vpn_exec_unusable == Preflight.blocking_reason(%{ok | vpn_exec: :missing})
    assert :mydia_is_root == Preflight.blocking_reason(%{ok | mydia_uid: :missing})

    assert :missing_net_admin ==
             Preflight.blocking_reason(%{ok | net_admin: :missing, sys_admin: :missing})

    assert :missing_pasta ==
             Preflight.blocking_reason(%{ok | pasta: :missing, vpn_exec: :missing})

    assert :vpn_exec_unusable ==
             Preflight.blocking_reason(%{ok | vpn_exec: :missing, mydia_uid: :missing})
  end

  test "the script's vpn_exec and mydia_uid lines block", %{tmp_dir: dir} do
    File.write!(Path.join(dir, "preflight"), "net_admin=ok\nvpn_exec=missing\n")
    assert {:ok, map} = Preflight.read(dir)
    assert :vpn_exec_unusable == Preflight.blocking_reason(map)

    File.write!(Path.join(dir, "preflight"), "net_admin=ok\nmydia_uid=missing\n")
    assert {:ok, map} = Preflight.read(dir)
    assert :mydia_is_root == Preflight.blocking_reason(map)
  end

  test "a split_group line is ignored", %{tmp_dir: dir} do
    File.write!(Path.join(dir, "preflight"), "split_group=missing\n")
    assert {:ok, map} = Preflight.read(dir)
    assert nil == Preflight.blocking_reason(map)
  end

  test "reasons lists the six blocking reasons" do
    assert [
             :missing_net_admin,
             :missing_tun,
             :missing_sys_admin,
             :missing_pasta,
             :vpn_exec_unusable,
             :mydia_is_root
           ] == Preflight.reasons()
  end

  test "src_valid_mark=missing alone is not blocking, and absent keys are not blocking",
       %{tmp_dir: dir} do
    File.write!(Path.join(dir, "preflight"), "net_admin=ok\ntun=ok\nsrc_valid_mark=missing\n")
    assert {:ok, map} = Preflight.read(dir)
    assert nil == Preflight.blocking_reason(map)
  end
end
