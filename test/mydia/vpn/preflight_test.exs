defmodule Mydia.Vpn.PreflightTest do
  use ExUnit.Case, async: true

  alias Mydia.Vpn.Preflight

  @moduletag :tmp_dir

  test "parses the five keys", %{tmp_dir: dir} do
    File.write!(
      Path.join(dir, "preflight"),
      "net_admin=ok\ntun=missing\nsys_admin=missing\npasta=ok\nsrc_valid_mark=missing\n"
    )

    assert {:ok,
            %{
              net_admin: :ok,
              tun: :missing,
              sys_admin: :missing,
              pasta: :ok,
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
    ok = %{net_admin: :ok, tun: :ok, sys_admin: :ok, pasta: :ok, src_valid_mark: :ok}
    assert nil == Preflight.blocking_reason(ok)
    assert :missing_net_admin == Preflight.blocking_reason(%{ok | net_admin: :missing})
    assert :missing_tun == Preflight.blocking_reason(%{ok | tun: :missing})
    assert :missing_sys_admin == Preflight.blocking_reason(%{ok | sys_admin: :missing})
    assert :missing_pasta == Preflight.blocking_reason(%{ok | pasta: :missing})

    assert :missing_net_admin ==
             Preflight.blocking_reason(%{ok | net_admin: :missing, sys_admin: :missing})
  end

  test "a split_group line is ignored", %{tmp_dir: dir} do
    File.write!(Path.join(dir, "preflight"), "split_group=missing\n")
    assert {:ok, map} = Preflight.read(dir)
    assert nil == Preflight.blocking_reason(map)
  end

  test "reasons lists the four blocking reasons" do
    assert [:missing_net_admin, :missing_tun, :missing_sys_admin, :missing_pasta] ==
             Preflight.reasons()
  end

  test "src_valid_mark=missing alone is not blocking, and absent keys are not blocking",
       %{tmp_dir: dir} do
    File.write!(Path.join(dir, "preflight"), "net_admin=ok\ntun=ok\nsrc_valid_mark=missing\n")
    assert {:ok, map} = Preflight.read(dir)
    assert nil == Preflight.blocking_reason(map)
  end
end
