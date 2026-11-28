defmodule Mydia.Config.Schema.BuiltInTorrentTest do
  use ExUnit.Case, async: true

  alias Mydia.Config.Schema.BuiltInTorrent

  test "defaults" do
    s = %BuiltInTorrent{}
    assert s.enabled == nil
    assert s.download_path == "/data/downloads"
    assert s.state_path == "/config/rqbit"
    assert s.listen_port == 51413
    assert s.api_port == 3030
    assert s.through_vpn == true
  end

  test "ports must be in 1..65535" do
    for field <- [:listen_port, :api_port], value <- [0, 70_000] do
      cs = BuiltInTorrent.changeset(%BuiltInTorrent{}, %{field => value})
      refute cs.valid?
      assert Keyword.has_key?(cs.errors, field)
    end

    assert BuiltInTorrent.changeset(%BuiltInTorrent{}, %{listen_port: 65_535}).valid?
  end

  test "env_vars/0 has one row per field" do
    rows = BuiltInTorrent.env_vars()
    assert length(rows) == 13
    assert rows |> Enum.map(&elem(&1, 0)) |> Enum.uniq() |> length() == 13
    assert {:seed_ratio, "MYDIA_TORRENT_SEED_RATIO"} in rows
    assert {:min_free_space_gb, "MYDIA_TORRENT_MIN_FREE_SPACE_GB"} in rows
    assert {:priority, "MYDIA_TORRENT_PRIORITY"} in rows
    assert {:through_vpn, "MYDIA_TORRENT_THROUGH_VPN"} in rows

    refute Enum.any?(rows, fn {field, _} -> String.starts_with?(Atom.to_string(field), "vpn_") end)

    assert {:listen_port, "MYDIA_TORRENT_PORT"} in rows
    assert {:download_limit_kib, "MYDIA_TORRENT_DOWNLOAD_LIMIT"} in rows
    assert {:upload_limit_kib, "MYDIA_TORRENT_UPLOAD_LIMIT"} in rows
  end

  test "changeset/2 bounds the rate limits to what rqbit accepts" do
    # rqbit's limiter bursts at the limit and errors on a 16 KiB block larger than that.
    min = BuiltInTorrent.min_rate_limit_kib()
    max = BuiltInTorrent.max_rate_limit_kib()
    assert min == 16
    assert max == 4_194_303

    for ok <- [min, max] do
      assert BuiltInTorrent.changeset(%BuiltInTorrent{}, %{download_limit_kib: ok}).valid?
    end

    for bad <- [0, min - 1, max + 1] do
      refute BuiltInTorrent.changeset(%BuiltInTorrent{}, %{upload_limit_kib: bad}).valid?
    end
  end
end
