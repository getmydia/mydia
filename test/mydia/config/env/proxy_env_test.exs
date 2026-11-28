defmodule Mydia.Config.Env.ProxyEnvTest do
  use ExUnit.Case, async: true

  alias Mydia.Config.Env.ProxyEnv

  test "reads only the Mydia-specific variables" do
    env = %{
      "MYDIA_PROXY_URL" => "http://p:1",
      "MYDIA_PROXY_BYPASS" => "a.com,b",
      "HTTP_PROXY" => "http://x:2"
    }

    assert ProxyEnv.load(&Map.get(env, &1)) == %{url: "http://p:1", bypass: "a.com,b"}
  end

  test "returns an empty map when nothing is set" do
    assert ProxyEnv.load(fn _ -> nil end) == %{}
  end

  test "reads the target and the category toggles" do
    env = %{
      "MYDIA_PROXY_TARGET" => "vpn",
      "MYDIA_PROXY_INDEXERS" => "false",
      "MYDIA_PROXY_METADATA" => "0",
      "MYDIA_PROXY_OTHER" => "true"
    }

    assert ProxyEnv.load(&Map.get(env, &1)) ==
             %{target: "vpn", indexers: false, metadata: false, other: true}
  end

  test "trims and downcases the target" do
    assert ProxyEnv.load(&Map.get(%{"MYDIA_PROXY_TARGET" => "VPN "}, &1)) == %{target: "vpn"}
    assert ProxyEnv.load(&Map.get(%{"MYDIA_PROXY_TARGET" => "  "}, &1)) == %{}
  end

  test "drops an unparseable toggle" do
    assert ProxyEnv.load(&Map.get(%{"MYDIA_PROXY_INDEXERS" => "maybe"}, &1)) == %{}
  end
end
